/* Transport-independent page controls. The embedding page supplies the
 * topic subscription and row fetch functions. */
const afuiWidgets = (function () {
  'use strict';
  const panel = () => new URLSearchParams(location.search).get('panel');
  /* The person's locale as this page shows it, a BCP 47 tag: what the page
   * reports in the viewer role of its hello, and what a renderer formats
   * numbers, dates and plurals in. Empty when the browser does not say. */
  const locale = () => (typeof navigator !== 'undefined' && typeof navigator.language === 'string' ? navigator.language : '');
  /* An aria-live region a page already declared, written to as text.
   *
   * `state` lands on `data-state` so a stylesheet can say what a status looks
   * like without this deciding it. Clearing is a first-class call rather than
   * `set('')`, because "nothing is happening" and "this says nothing" are
   * different things to a screen reader. */
  function status(element) {
    return {
      set(text, state) {
        if (!element) return;
        element.textContent = text;
        if (state) element.dataset.state = state;
        else delete element.dataset.state;
      },
      clear() {
        if (!element) return;
        element.textContent = '';
        delete element.dataset.state;
      },
    };
  }

  /* Whether this page is still hearing from its own session.
   *
   * The other direction from `status`: that word is the Provider's and lands
   * on `data-state`, which is why nothing styles it. This word is AFUI's own —
   * `connecting`, `live`, `reconnecting`, `closed` — so it lands on
   * `data-afui-connection`, where the baseline stylesheet can say what "what
   * you are looking at may already be wrong" looks like without any page
   * deciding it again.
   *
   * The wording stays yours. `words` is optional and may cover only some of
   * the four, for a line that carries page messages as well and must not have
   * them overwritten; pass none and this only marks the element.
   *
   * `connecting` is painted here rather than delivered to `onConnectionState`.
   * It is true from this call until the first connection is established, and
   * announcing a state a page is already in is not information — which is why
   * a `connecting` branch in a connection handler is a branch that never runs.
   *
   * The returned function takes exactly what `onConnectionState` is given,
   * `{state, error}`, so it can be that callback itself. */
  function connection(element, words) {
    const wording = words || {};
    function show({state}) {
      if (!element) return;
      element.dataset.afuiConnection = state;
      if (typeof wording[state] === 'string') element.textContent = wording[state];
    }
    show({state: 'connecting'});
    return show;
  }
  /* The one channel to the window frame this page may be running inside.
   *
   * Both primitives below talk through it, so the frame receives one kind of
   * message from one page and each field has exactly one writer. What is sent
   * is never identity: whose program this is and what the session is on are the
   * listener's word, and a page repeating either into a head it does not own
   * would be a page naming itself in somebody else's chrome.
   *
   * `'*'` because a frame that isolates by sandbox has no origin to name, and
   * nothing sent here is worth keeping from whoever is already holding the
   * page. The answer is remembered so a primitive created later still hears it. */
  const frameChannel = (function () {
    const answered = [];
    const departures = [];
    let answer = null;

    function tell(fields) {
      if (window.parent === window) return;
      try {
        window.parent.postMessage({afui: 1, type: 'head', ...fields}, '*');
      } catch (failure) {
        /* A parent that cannot be posted to is, as far as this page is
         * concerned, no frame at all. Everything still works. */
      }
    }

    if (window.parent !== window) {
      window.addEventListener('message', event => {
        if (event.source !== window.parent) return;
        const message = event.data;
        if (!message || message.afui !== 1) return;
        if (message.type === 'frame') {
          answer = {head: Boolean(message.head), navigation: Boolean(message.navigation)};
          for (const listener of answered) listener(answer);
          return;
        }
        if (message.type === 'back') {
          for (const listener of departures) listener();
        }
      });
    }

    return {
      tell,
      /* Says hello as much as it asks anything: a frame learns from an empty
       * head that the page it is holding speaks at all, and answers with what
       * it draws. */
      hello() {
        tell({});
      },
      onAnswer(listener) {
        answered.push(listener);
        if (answer) listener(answer);
      },
      onBack(listener) {
        departures.push(listener);
      },
    };
  })();

  /* What the window frame around this page should say about it.
   *
   * A framed page otherwise has two heads. The frame draws one — the name of
   * the program, what the session is on, the controls that act on the window —
   * and the page draws its own underneath saying those same things again. On
   * the width these sessions are opened at, the second one is a row of the
   * screen spent on nothing.
   *
   * So the page asks rather than assumes: `onHead` is called with `true` when
   * there is a head out there, and a page that hears it drops its own and
   * sends up the two things a frame cannot know — where the page is, and how
   * what it is showing is going. It is called with nothing at all when the page
   * is a window or a direct link, which is why the page's own head is what it
   * starts with and hiding it is what it does on being told.
   *
   * A frame may cap either, dress either, or ignore both. */
  function frame(options) {
    const settings = options || {};
    let head = false;

    frameChannel.onAnswer(state => {
      head = state.head;
      if (settings.onHead) settings.onHead(state.head);
    });
    frameChannel.hello();

    return {
      /* Where the page is now — `null` to say nothing and leave the frame
       * showing whatever the session itself is on. */
      title(text) {
        frameChannel.tell({title: text === null || text === undefined ? null : String(text)});
      },
      /* One short line about what is being shown, and optionally which of
       * AFUI's own connection words it is: a frame that knows the vocabulary
       * dresses the line the same way this page's baseline would. */
      status(text, state) {
        frameChannel.tell({
          status: text === null || text === undefined ? null : String(text),
          state: state || '',
        });
      },
      get head() {
        return head;
      },
    };
  }

  /* A second screen inside one page, and every way out of it agreeing.
   *
   * A page that opens one record over its list has made a place: on the width
   * this kind of session is opened at most often, that record covers the list
   * completely. Whatever the person then reaches for has to mean the same one
   * thing — the system back gesture, the key that closes things, a control the
   * page drew, and the navigation control of a window frame the page may be
   * running inside. A page that pushes nothing loses the first of those (back
   * leaves the page entirely, from under the record); a page that pushes on
   * every disclosure loses it the other way, and it takes a dozen gestures to
   * leave a page somebody opened from a message.
   *
   * What this owns is the browser mechanics: one entry per place entered,
   * `popstate` in both directions, Escape, the focus that goes back to whatever
   * opened the place, and the frame handshake below. What it renders is
   * nothing. `show` and `hide` are the page's own, because what a place looks
   * like — a pane beside the list, a screen over it — is a question about this
   * page's width and this page's content, and no answer to it belongs here.
   *
   * `at` and `show` are a pair rather than one "you left" callback because a
   * place is somewhere a person can arrive: going forward again, or opening a
   * link that already names it. `at` is asked what the address names now, and
   * whatever it returns is handed to `show`.
   *
   *   const record = afui.place({
   *     at: () => new URLSearchParams(location.hash.slice(1)).get('record'),
   *     show: id => openRecord(id),
   *     hide: () => closeRecord(),
   *     onFrame: frame => backButton.hidden = frame.navigation,
   *   });
   *   // after the page has shown it, and before the page writes the address:
   *   record.enter(record.name);
   *
   * A page still has to be able to rebuild itself from its own URL; this makes
   * the place part of that URL's job explicit rather than adding a second store
   * beside it. */
  function place(options) {
    const settings = options || {};
    let inside = false;
    let returnFocus = null;

    /* The one thing a place tells the frame: that there is somewhere in here
     * to come back from. What the head then says about it is the page's, sent
     * through `frame` above — a place is navigation, not a title. */
    function announce() {
      frameChannel.tell({back: inside});
    }

    /* Entered by the person, here, now.
     *
     * Call it once the place is on screen and before writing the place into
     * the address: what is pushed is a duplicate of the address the person is
     * already at, so the entry below keeps the page as they left it and the
     * page's own `replaceState` writes the place into this new one.
     *
     * Entering a second place without leaving the first pushes nothing. Moving
     * from one record to another beside the same list is not somewhere new to
     * come back from; it is the same place showing something else. */
    function enter() {
      if (inside) return;
      history.pushState(null, '', location.href);
      inside = true;
      returnFocus = document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
      announce();
    }

    /* The person asked to leave, by whichever of the four ways.
     *
     * Going back rather than tearing the place down directly, so the entry
     * this page pushed is spent rather than left above the person: `popstate`
     * below does the leaving, once, whoever asked for it. */
    function leave() {
      if (inside) history.back();
    }

    function departed() {
      if (!inside) return;
      inside = false;
      announce();
      if (settings.hide) settings.hide();
      if (returnFocus && returnFocus.isConnected) returnFocus.focus();
      returnFocus = null;
    }

    /* The person moved through their own history. Match the address rather
     * than assume which way they went: out of the place closes it, back into
     * one opens it, and arriving this way pushes nothing — the entry is
     * already theirs. */
    window.addEventListener('popstate', () => {
      const token = settings.at ? settings.at() : null;
      if (token === null || token === undefined || token === false) {
        departed();
        return;
      }
      inside = true;
      if (settings.show) settings.show(token);
    });

    if (settings.escape !== false) {
      document.addEventListener('keydown', event => {
        if (event.key !== 'Escape' || !inside) return;
        event.preventDefault();
        leave();
      });
    }

    /* A frame's navigation control is one more way out of the same place. */
    frameChannel.onBack(leave);
    if (settings.onFrame) {
      frameChannel.onAnswer(state => settings.onFrame({navigation: state.navigation}));
    }
    frameChannel.hello();

    return {
      enter,
      leave,
      get entered() {
        return inside;
      },
    };
  }

  /* Many equal-height rows, of which only the visible ones exist.
   *
   * Only the windowing: the page creates the viewport, the one child that
   * stands for the full height, and each row element; this sets positions and
   * heights and reuses elements as the page scrolls. What a row shows and
   * where its data comes from are the page's. A row is drawn with
   * `render(element, index)`, which should use `textContent` and attributes.
   *
   * A browser caps one element's height, so a count whose height would exceed
   * 15,000,000px is cut to fit and `clamped` says so; the page decides what to
   * tell the person. */
  function list(options) {
    const settings = options || {};
    const {viewport, content, rowHeight, create, render, onRange} = settings;
    if (!viewport || typeof viewport !== 'object') throw new TypeError('list needs a viewport element');
    if (!content || typeof content !== 'object') throw new TypeError('list needs a content element');
    if (typeof rowHeight !== 'number' || !(rowHeight > 0)) throw new TypeError('list needs a positive rowHeight');
    if (typeof create !== 'function') throw new TypeError('list needs a create function');
    if (typeof render !== 'function') throw new TypeError('list needs a render function');
    if (onRange !== undefined && typeof onRange !== 'function') throw new TypeError('onRange must be a function');

    const maxHeightPx = 15000000;
    const shown = new Map(); // index -> element
    const idle = [];
    let count = 0;
    let clamped = false;
    let frame = null;
    let rangeTimer = null;
    let lastRange = null;
    let wanted = [0, 0];
    let frameIsAnimation = false;
    let destroyed = false;
    let observer = null;

    content.style.position = 'relative';
    content.style.height = '0px';

    function place(element, index) {
      element.style.position = 'absolute';
      element.style.height = rowHeight + 'px';
      element.style.transform = 'translateY(' + index * rowHeight + 'px)';
    }

    function layout(redraw) {
      if (destroyed) return;
      const first = Math.floor(viewport.scrollTop / rowHeight);
      const visible = Math.ceil(viewport.clientHeight / rowHeight) + 1;
      const from = Math.max(0, first - visible);
      const to = Math.min(count, first + visible * 2);
      for (const [index, element] of [...shown]) {
        if (index >= from && index < to) continue;
        shown.delete(index);
        element.remove();
        idle.push(element);
      }
      for (let index = from; index < to; index += 1) {
        const existing = shown.get(index);
        if (existing) {
          if (redraw) render(existing, index);
          continue;
        }
        const element = idle.pop() || create();
        place(element, index);
        render(element, index);
        shown.set(index, element);
        content.appendChild(element);
      }
      wanted = [from, to - from];
      if (onRange && rangeTimer === null) {
        rangeTimer = setTimeout(() => {
          rangeTimer = null;
          if (destroyed) return;
          const key = wanted[0] + ':' + wanted[1];
          if (key === lastRange) return;
          lastRange = key;
          onRange(wanted[0], wanted[1]);
        }, 50);
      }
    }

    function schedule() {
      if (frame !== null || destroyed) return;
      const run = () => {
        frame = null;
        layout(false);
      };
      frameIsAnimation = typeof requestAnimationFrame === 'function';
      frame = frameIsAnimation ? requestAnimationFrame(run) : setTimeout(run, 16);
    }

    viewport.addEventListener('scroll', schedule, {passive: true});
    if (typeof ResizeObserver === 'function') {
      observer = new ResizeObserver(schedule);
      observer.observe(viewport);
    }
    schedule();

    return {
      get clamped() {
        return clamped;
      },
      setCount(total, anchor) {
        const limit = Math.floor(maxHeightPx / rowHeight);
        clamped = total > limit;
        count = Math.max(0, Math.min(total, limit));
        content.style.height = count * rowHeight + 'px';
        if (anchor) viewport.scrollTop += (anchor.to - anchor.from) * rowHeight;
        layout(true);
      },
      refresh() {
        layout(true);
      },
      scrollTo(index) {
        const top = index * rowHeight;
        if (top >= viewport.scrollTop && top + rowHeight <= viewport.scrollTop + viewport.clientHeight) return;
        viewport.scrollTop = top;
        layout(false);
      },
      first() {
        return Math.floor(viewport.scrollTop / rowHeight);
      },
      destroy() {
        if (destroyed) return;
        destroyed = true;
        viewport.removeEventListener('scroll', schedule);
        if (observer) observer.disconnect();
        if (frame !== null) {
          if (frameIsAnimation) cancelAnimationFrame(frame);
          else clearTimeout(frame);
        }
        if (rangeTimer !== null) clearTimeout(rangeTimer);
        for (const element of shown.values()) element.remove();
        shown.clear();
        idle.length = 0;
      },
    };
  }

  function rows(options, watchKey) {
        const config = options || {};
        if (typeof config.fetch !== 'function') throw new TypeError('rows needs a fetch function');
        const chunk = config.chunk > 0 ? config.chunk : 200;
        const keep = config.keep > 0 ? config.keep : 2000;
        return {
          open(key, openOptions) {
            const opened = openOptions || {};
            const held = new Map(); // index -> {hash, value, stale}
            let count = null;
            let revision = null;
            let topicRevision = null;
            // A topic revision arrived and no reply has been taken in since, so the
            // count may be out of date even when no held row is stale.
            let countStale = false;
            let needed = [];
            let inFlight = null;
            let retryTimer = null;
            let closed = false;
            let unwatch = null;

            function nextWanted() {
              for (const [first, length] of needed) {
                const end = count === null ? first + length : Math.min(first + length, count);
                for (let index = first; index < end; index += 1) {
                  const row = held.get(index);
                  if (!row || row.stale) return {index, end};
                }
              }
              // Nothing shown is missing or stale, but the sequence may have grown from
              // nothing, or shrunk to it: ask for one row to learn the new count.
              if (countStale && needed.length > 0) return {index: needed[0][0], end: needed[0][0] + 1};
              return null;
            }

            function distance(index) {
              let best = Infinity;
              for (const [first, length] of needed) {
                const gap = index < first ? first - index : index >= first + length ? index - (first + length - 1) : 0;
                if (gap < best) best = gap;
              }
              return best;
            }

            function evict() {
              if (held.size <= keep) return;
              const order = [...held.keys()].sort((a, b) => distance(b) - distance(a));
              for (const index of order) {
                if (held.size <= keep) break;
                held.delete(index);
              }
            }

            function retryLater() {
              if (closed || retryTimer !== null) return;
              retryTimer = setTimeout(() => {
                retryTimer = null;
                pump();
              }, 1000);
            }

            function accept(result) {
              let reset = false;
              if (revision !== null && result.revision !== revision) {
                held.clear();
                reset = true;
              }
              revision = result.revision;
              countStale = false;
              if (typeof result.count === 'number') count = result.count;
              let progressed = false;
              for (const row of result.rows || []) {
                if (row.value !== undefined) {
                  held.set(row.index, {hash: row.hash, value: row.value, stale: false});
                  progressed = true;
                } else {
                  const existing = held.get(row.index);
                  if (existing && existing.hash === row.hash) {
                    existing.stale = false;
                    progressed = true;
                  }
                }
              }
              if (count !== null) {
                for (const index of [...held.keys()]) if (index >= count) held.delete(index);
              }
              evict();
              inFlight = null;
              if (opened.onChange) opened.onChange({reset});
              // A reply that settled nothing would be asked for again at once;
              // wait instead of spinning against a provider that cannot answer.
              if (progressed || reset) pump();
              else retryLater();
            }

            function pump() {
              if (closed || inFlight) return;
              const wanted = nextWanted();
              if (!wanted) return;
              const length = Math.min(chunk, wanted.end - wanted.index);
              const hashes = [];
              for (let index = wanted.index; index < wanted.index + length; index += 1) {
                const row = held.get(index);
                hashes.push(row ? row.hash : 0);
              }
              const controller = new AbortController();
              const mine = {controller, first: wanted.index, count: length};
              inFlight = mine;
              let pendingResult;
              try {
                pendingResult = Promise.resolve(config.fetch(key, wanted.index, length, hashes, {signal: controller.signal}));
              } catch (failure) {
                pendingResult = Promise.reject(failure);
              }
              pendingResult.then(result => {
                if (inFlight === mine && !closed) accept(result);
              }, () => {
                if (inFlight !== mine) return;
                inFlight = null;
                retryLater();
              });
            }

            if (opened.watch !== false) {
              // Registered before any fetch: a change between the two would
              // otherwise be missed by both.
              unwatch = watchKey(key, (payload, info) => {
                if (opened.onTopic) opened.onTopic(payload);
                if (info.version === topicRevision) return;
                topicRevision = info.version;
                countStale = true;
                for (const row of held.values()) row.stale = true;
                pump();
              });
            }

            return {
              get count() {
                return count;
              },
              get revision() {
                return revision;
              },
              get(index) {
                const row = held.get(index);
                return row ? row.value : undefined;
              },
              need(ranges) {
                needed = (ranges || []).map(([first, length]) => [first, length]);
                if (inFlight && !needed.some(([first, length]) =>
                  first < inFlight.first + inFlight.count && inFlight.first < first + length)) {
                  inFlight.controller.abort();
                  inFlight = null;
                }
                pump();
              },
              close() {
                if (closed) return;
                closed = true;
                if (inFlight) inFlight.controller.abort();
                inFlight = null;
                if (retryTimer !== null) clearTimeout(retryTimer);
                retryTimer = null;
                if (unwatch) unwatch();
                held.clear();
              },
            };
          },
        };

  }
  return {panel, locale, status, connection, frame, place, list, rows};
})();
