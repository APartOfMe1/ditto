// Loads pages for built-in modules, then any extension pages.
// Built-in module pages live in js/modules/<id>.js.

const BUILTIN = ['library', 'timewarp', 'vocoder', 'media'];

export async function loadModulePages() {
  for (const id of BUILTIN) {
    try {
      await import(`./modules/${id}.js`);
    } catch (e) {
      console.error(`module page ${id} failed`, e);
    }
  }
}
