//! Code effects compiled to WebAssembly, run in the `wasmi` interpreter.
//!
//! The sandbox has no imports at all: an effect can only read and write its
//! own memory, so it cannot touch files, the network or the rest of the app.
//! Every block runs on a fuel budget; an effect that blows it (or traps) is
//! switched to pass-through and reported, instead of stalling the audio.
//!
//! ABI v1 (all exports; `f32` samples, little-endian memory):
//! - `memory`
//! - `ditto_prepare(sample_rate: f32, max_block: i32) -> i32` returns a pointer
//!   to a buffer of `max_block` f32 samples the host fills and reads back.
//! - `ditto_process(n: i32)` processes the first `n` samples in place.
//! - optional `ditto_params() -> i32`: pointer to one f32 per declared parameter,
//!   written by the host before every block, in manifest order.
//! - optional `ditto_latency() -> i32` and `ditto_reset()`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use ditto_engine::{Effect, Params};
use wasmi::{Config, Engine, Linker, Memory, Module, Store, TypedFunc};
use ditto_strings::tr;

/// Instructions allowed per sample. ~2k is plenty for filters, delays and
/// small FFTs; a runaway loop is caught within one block.
pub const FUEL_PER_SAMPLE: u64 = 2_000;

#[derive(Clone)]
pub struct WasmCode {
    engine: Engine,
    module: Module,
}

impl WasmCode {
    /// Compiles `.wasm` bytes or `.wat` text.
    pub fn compile(bytes: &[u8]) -> Result<Self> {
        let bin = if bytes.starts_with(b"\0asm") { bytes.to_vec() } else { wat::parse_bytes(bytes).context("not valid .wat text")?.into_owned() };
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        let engine = Engine::new(&cfg);
        let module = Module::new(&engine, &bin[..]).map_err(|e| anyhow!("{e}"))?;
        for need in ["memory", "ditto_prepare", "ditto_process"] {
            if module.get_export(need).is_none() {
                anyhow::bail!(tr!("extensions.missing_export_need", need = need));
            }
        }
        if module.imports().len() > 0 {
            anyhow::bail!(tr!("extensions.effects_may_not_import_anything", value = module.imports().map(|i| format!("{}.{}", i.module(), i.name())).collect::<Vec<_>>().join(", ")));
        }
        Ok(Self { engine, module })
    }
}

pub struct WasmEffect {
    id: String,
    name: String,
    params: Arc<Params>,
    store: Store<()>,
    memory: Memory,
    prepare: TypedFunc<(f32, i32), i32>,
    process: TypedFunc<i32, ()>,
    params_fn: Option<TypedFunc<(), i32>>,
    latency_fn: Option<TypedFunc<(), i32>>,
    reset_fn: Option<TypedFunc<(), ()>>,
    buf_ptr: usize,
    par_ptr: Option<usize>,
    max_block: usize,
    latency: usize,
    /// Set when the effect ran out of fuel or trapped; it then passes audio through.
    pub tripped: Arc<AtomicBool>,
}

impl WasmEffect {
    pub fn new(code: &WasmCode, id: &str, name: &str, params: Arc<Params>, tripped: Arc<AtomicBool>) -> Result<Self> {
        let mut store = Store::new(&code.engine, ());
        store.set_fuel(50_000_000).ok();
        let linker = Linker::<()>::new(&code.engine);
        let inst = linker.instantiate(&mut store, &code.module).map_err(|e| anyhow!("{e}"))?.start(&mut store).map_err(|e| anyhow!("{e}"))?;
        let memory = inst.get_memory(&store, "memory").ok_or_else(|| anyhow!(tr!("extensions.no_memory_export")))?;
        let prepare = inst.get_typed_func::<(f32, i32), i32>(&store, "ditto_prepare").map_err(|e| anyhow!("ditto_prepare: {e}"))?;
        let process = inst.get_typed_func::<i32, ()>(&store, "ditto_process").map_err(|e| anyhow!("ditto_process: {e}"))?;
        let params_fn = inst.get_typed_func::<(), i32>(&store, "ditto_params").ok();
        let latency_fn = inst.get_typed_func::<(), i32>(&store, "ditto_latency").ok();
        let reset_fn = inst.get_typed_func::<(), ()>(&store, "ditto_reset").ok();
        let mut fx = Self {
            id: id.into(),
            name: name.into(),
            params,
            store,
            memory,
            prepare,
            process,
            params_fn,
            latency_fn,
            reset_fn,
            buf_ptr: 0,
            par_ptr: None,
            max_block: 0,
            latency: 0,
            tripped,
        };
        // Prepare once now so errors show up at load time, not mid-call.
        fx.try_prepare(48_000.0, 1024)?;
        Ok(fx)
    }

    fn try_prepare(&mut self, sr: f32, max_block: usize) -> Result<()> {
        self.store.set_fuel(100_000_000).ok();
        let ptr = self.prepare.call(&mut self.store, (sr, max_block as i32)).map_err(|e| anyhow!(tr!("extensions.ditto_prepare_failed_error", error = e)))?;
        let len = self.memory.data_size(&self.store);
        let ptr = ptr as u32 as usize;
        if ptr + max_block * 4 > len {
            anyhow::bail!(tr!("extensions.buffer_pointer_is_outside_memory"));
        }
        self.buf_ptr = ptr;
        self.max_block = max_block;
        self.par_ptr = match &self.params_fn {
            Some(f) => {
                let p = f.call(&mut self.store, ()).map_err(|e| anyhow!(tr!("extensions.ditto_params_failed_error", error = e)))? as u32 as usize;
                if p + self.params.len() * 4 > len {
                    anyhow::bail!(tr!("extensions.params_pointer_is_outside_memory"));
                }
                Some(p)
            }
            None => None,
        };
        self.latency = match &self.latency_fn {
            Some(f) => f.call(&mut self.store, ()).map(|v| v.max(0) as usize).unwrap_or(0),
            None => 0,
        };
        Ok(())
    }
}

impl Effect for WasmEffect {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn params(&self) -> &Arc<Params> {
        &self.params
    }
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        if self.try_prepare(sample_rate, max_block).is_err() {
            self.tripped.store(true, Ordering::Relaxed);
        }
    }
    fn process(&mut self, buf: &mut [f32]) {
        if self.tripped.load(Ordering::Relaxed) {
            return;
        }
        let n = buf.len().min(self.max_block);
        {
            let mem = self.memory.data_mut(&mut self.store);
            if let Some(p) = self.par_ptr {
                for i in 0..self.params.len() {
                    mem[p + i * 4..p + i * 4 + 4].copy_from_slice(&self.params.get(i).to_le_bytes());
                }
            }
            for (i, s) in buf[..n].iter().enumerate() {
                let o = self.buf_ptr + i * 4;
                mem[o..o + 4].copy_from_slice(&s.to_le_bytes());
            }
        }
        self.store.set_fuel(FUEL_PER_SAMPLE * n as u64 + 10_000).ok();
        if self.process.call(&mut self.store, n as i32).is_err() {
            // Out of fuel or a trap: keep the dry signal and stop calling it.
            self.tripped.store(true, Ordering::Relaxed);
            return;
        }
        let mem = self.memory.data(&self.store);
        for (i, s) in buf[..n].iter_mut().enumerate() {
            let o = self.buf_ptr + i * 4;
            let v = f32::from_le_bytes([mem[o], mem[o + 1], mem[o + 2], mem[o + 3]]);
            *s = if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 };
        }
    }
    fn latency_samples(&self) -> usize {
        self.latency
    }
    fn reset(&mut self) {
        if let Some(f) = &self.reset_fn {
            self.store.set_fuel(10_000_000).ok();
            let _ = f.call(&mut self.store, ());
        }
    }
}

/// The example effect the "New from template" button writes: a gain plus a
/// simple one-pole low-pass, in WebAssembly text so it needs no compiler.
pub const TEMPLATE_WAT: &str = r#";; Ditto code effect, ABI v1. Edit and save: Ditto reloads it right away.
;; Params (see manifest.json): 0 = gain (dB), 1 = tone (0..1, low-pass amount).
(module
  (memory (export "memory") 2)
  (global $state (mut f32) (f32.const 0))
  ;; Memory layout: params at 0 (16 floats), audio buffer at 64.
  (func (export "ditto_prepare") (param $sr f32) (param $max i32) (result i32)
    (global.set $state (f32.const 0))
    (i32.const 64))
  (func (export "ditto_params") (result i32) (i32.const 0))
  (func (export "ditto_process") (param $n i32)
    (local $i i32) (local $p i32) (local $x f32) (local $g f32) (local $a f32)
    ;; gain: 10^(dB/20) ~= exp(dB * 0.1151); a cheap approximation is fine here
    (local.set $g (call $db (f32.load (i32.const 0))))
    (local.set $a (f32.sub (f32.const 1) (f32.mul (f32.load (i32.const 4)) (f32.const 0.95))))
    (block $done
      (loop $next
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (local.set $p (i32.add (i32.const 64) (i32.shl (local.get $i) (i32.const 2))))
        (local.set $x (f32.load (local.get $p)))
        ;; state += a * (x - state)
        (global.set $state (f32.add (global.get $state) (f32.mul (local.get $a) (f32.sub (local.get $x) (global.get $state)))))
        (f32.store (local.get $p) (f32.mul (global.get $state) (local.get $g)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next))))
  ;; dB to linear via 2^(dB/6.0206) using repeated squaring of a small power series.
  (func $db (param $d f32) (result f32)
    (local $x f32) (local $y f32)
    (local.set $x (f32.mul (local.get $d) (f32.const 0.0144)))   ;; dB * ln(10)/20 / 8
    ;; e^x ~= 1 + x + x^2/2 + x^3/6, then raise to the 8th power
    (local.set $y (f32.add (f32.const 1) (f32.add (local.get $x) (f32.add (f32.mul (f32.mul (local.get $x) (local.get $x)) (f32.const 0.5)) (f32.mul (f32.mul (f32.mul (local.get $x) (local.get $x)) (local.get $x)) (f32.const 0.16667))))))
    (local.set $y (f32.mul (local.get $y) (local.get $y)))
    (local.set $y (f32.mul (local.get $y) (local.get $y)))
    (f32.mul (local.get $y) (local.get $y)))
)
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use ditto_engine::ParamSpec;

    fn params() -> Arc<Params> {
        Params::new(vec![ParamSpec::new("gain", "Gain", -24.0, 24.0, 0.0, "dB"), ParamSpec::new("tone", "Tone", 0.0, 1.0, 0.0, "")])
    }

    #[test]
    fn template_runs_and_applies_gain() {
        let code = WasmCode::compile(TEMPLATE_WAT.as_bytes()).unwrap();
        let p = params();
        let mut fx = WasmEffect::new(&code, "ext.test", "Test", p.clone(), Arc::new(AtomicBool::new(false))).unwrap();
        fx.prepare(48_000.0, 512);
        let mut x = vec![0.5f32; 480];
        fx.process(&mut x);
        assert!((x[479] - 0.5).abs() < 0.01, "unity gain, got {}", x[479]);
        p.set(0, -6.0);
        let mut x = vec![0.5f32; 480];
        fx.process(&mut x);
        assert!((x[479] - 0.25).abs() < 0.02, "-6 dB, got {}", x[479]);
        assert!(!fx.tripped.load(Ordering::Relaxed));
    }

    #[test]
    fn runaway_effect_is_bypassed() {
        let wat = r#"(module (memory (export "memory") 1)
            (func (export "ditto_prepare") (param f32 i32) (result i32) (i32.const 0))
            (func (export "ditto_process") (param i32) (loop $l (br $l))))"#;
        let code = WasmCode::compile(wat.as_bytes()).unwrap();
        let mut fx = WasmEffect::new(&code, "ext.loop", "Loop", Params::new(vec![]), Arc::new(AtomicBool::new(false))).unwrap();
        fx.prepare(48_000.0, 256);
        let mut x = vec![0.3f32; 256];
        let t = std::time::Instant::now();
        fx.process(&mut x);
        assert!(t.elapsed().as_millis() < 500);
        assert!(fx.tripped.load(Ordering::Relaxed));
        assert_eq!(x[0], 0.3, "dry signal kept");
    }

    #[test]
    fn imports_are_rejected() {
        let wat = r#"(module (import "env" "open" (func)) (memory (export "memory") 1)
            (func (export "ditto_prepare") (param f32 i32) (result i32) (i32.const 0))
            (func (export "ditto_process") (param i32)))"#;
        assert!(WasmCode::compile(wat.as_bytes()).is_err());
    }
}
