// The renderer's one clock. A value that depends on the current time (a relative date, a time elapsed up to now) is
// recomputed whenever the clock ticks, and only while something depends on it: the timer exists exactly as long as
// there is a subscriber. The time itself reaches an expression as `now` in its scope, never from inside a function,
// so an expression stays a pure function of its data and of `now`.
const CLOCK_TICK_MS = 1000;
// `host` supplies the time and the timer; the page's globals unless a caller injects a clock of its own.
function createClock(host = globalThis) {
  const listeners = new Set();
  let timer = null;
  const tick = () => { for (const listener of [...listeners]) if (listeners.has(listener)) listener(); };
  return {
    now: () => host.Date.now(),
    // Calls `listener` at every tick until the returned function is called; calling that again does nothing.
    subscribe(listener) {
      listeners.add(listener);
      if (timer === null) timer = host.setInterval(tick, CLOCK_TICK_MS);
      return () => {
        if (!listeners.delete(listener) || listeners.size || timer === null) return;
        host.clearInterval(timer);
        timer = null;
      };
    },
    // How many are listening, for a test of the unsubscribing.
    get subscribers() { return listeners.size; },
  };
}
