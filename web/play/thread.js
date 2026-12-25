let player = null;

onmessage = async ({ data }) => {
  try {
    player = await import(data.url);
    await player.default({ module_or_path: data.wasm, memory: data.memory, thread_stack_size: 8388608 });
  } catch {
    return;
  }
  try {
    player.thread();
  } catch (e) {
    player.thread_stopped(String(e?.stack || e));
  }
};
