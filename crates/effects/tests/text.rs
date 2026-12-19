//! Built-in effects take their names from the app's text file; this makes
//! sure a new effect or setting doesn't quietly fall back to the code's English.

use ditto_effects::{register_builtin, text_key};
use ditto_engine::{EffectRegistry, ParamKind};
use ditto_strings::has;

#[test]
fn every_builtin_effect_is_named_in_the_text_file() {
    let mut reg = EffectRegistry::new();
    register_builtin(&mut reg);
    let mut missing = Vec::new();
    let need = |missing: &mut Vec<String>, k: String| {
        if !has(&k) {
            missing.push(k);
        }
    };
    for e in reg.list() {
        let id = text_key(e.id.trim_start_matches("core."));
        need(&mut missing, format!("effects.{id}"));
        need(&mut missing, format!("effects.{id}_about"));
        for p in &e.params {
            let pk = format!("effects.{id}_{}", text_key(&p.id));
            need(&mut missing, pk.clone());
            if let ParamKind::Enum { options } = &p.kind {
                // Options are already reworded, so check by count instead.
                let n = ditto_strings::keys().iter().filter(|k| k.starts_with(&format!("{pk}_"))).count();
                if n < options.len() {
                    missing.push(format!("{pk}_* ({n} of {} options)", options.len()));
                }
            }
        }
    }
    assert!(missing.is_empty(), "add these to the \"effects\" group of apps/ditto/ui/strings/en.json:\n{}", missing.join("\n"));
}
