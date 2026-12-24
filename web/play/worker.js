let web = null;
const queue = [];

function run([kind, job, id]) {
  const out = web.work(kind, job);
  postMessage(id === undefined ? [kind, out] : [kind, out, id], [out.buffer]);
}

onmessage = async ({ data }) => {
  if (Array.isArray(data)) {
    if (web) run(data);
    else queue.push(data);
    return;
  }
  try {
    const player = await import(data.url);
    await player.default({ module_or_path: data.wasm });
    if (typeof player.work !== 'function') throw new Error();
    web = player;
  } catch {
    postMessage(null);
    return;
  }
  queue.splice(0).forEach(run);
};
