/* AFUI's page kernel: the building material a Provider's own runtime is made
 * of, not a third source of page behaviour.
 *
 * A frontend still cannot supply JavaScript. This source is spliced into the
 * Provider's trusted runtime — under a per-session nonce, or served as the
 * Provider's own file — which is why it may exist at all. What it removes is
 * the part every live page would otherwise write for itself: deriving the session
 * root, connecting to the typed AFUI runtime, correlating and replaying calls,
 * resynchronizing retained state and ordered events after a disconnect, and
 * half a dozen small pieces of care that are only interesting when missing.
 *
 * `afui` is a lexical binding, not a global. Concatenate this ahead of your own
 * runtime inside one function scope and it is in scope; nothing here writes to
 * `window`, so two pages on one origin cannot see each other's kernels.
 *
 * Nothing here renders. Every text write is `textContent`, every element comes
 * from the caller, and there is no template, no diff and no state store —
 * because a page's shape is the Provider's, and a library that started deciding
 * it would be deciding what a person sees.
 */
const afui = (function () {
  'use strict';

  /* The session wire codec: protobuf, hand-written and covering only the
   * session protocol, `spec/afui-session-v2/session.proto`, because pulling a
   * library into a kernel that must stay one self-contained file would cost
   * more than the hundred lines this takes. The tables below are generated
   * from that file; a field or frame kind they do not list is skipped on read,
   * which is what lets a newer peer talk to this one.
   *
   * A decoded message holds only the fields that were on the wire, with these
   * exceptions: a payload always has `encoding` and `data`, a message with a
   * oneof gets `kind` naming the member that was set, a map is a plain object,
   * and an enum is its word (`DISPOSITION_NEW` is `'new'`); an enum number this
   * table does not know is left out, as its zero word is. */
  const wire = (function () {
    // BEGIN GENERATED wire-schema: scripts/test.sh generate
    const schemas = {
      "Batch": {fields: [[1,"frames","Frame",1]], oneof: []},
      "Frame": {fields: [[1,"sequence","uint64",0],[2,"hello","Hello",0],[3,"welcome","Welcome",0],[4,"synced","Synced",0],[5,"closed","Closed",0],[6,"rejected","Rejected",0],[7,"ping","Ping",0],[8,"pong","Pong",0],[9,"ack","Ack",0],[10,"value","Value",0],[11,"watch","Watch",0],[12,"message","Message",0],[13,"restart","Restart",0],[14,"request","Request",0],[15,"request_progress","RequestProgress",0],[16,"request_result","RequestResult",0],[17,"request_cancel","RequestCancel",0],[18,"focus","Focus",0],[19,"hosts","Hosts",0],[20,"participant_active","ParticipantActive",0],[21,"bytes_wanted","BytesWanted",0],[22,"bytes_read","BytesRead",0],[23,"bytes_chunk","BytesChunk",0],[24,"bytes_failed","BytesFailed",0],[25,"bytes_read_cancel","BytesReadCancel",0],[26,"bytes_release","BytesRelease",0],[27,"piece","Piece",0],[28,"visibility","Visibility",0]], oneof: ["hello","welcome","synced","closed","rejected","ping","pong","ack","value","watch","message","restart","request","request_progress","request_result","request_cancel","focus","hosts","participant_active","bytes_wanted","bytes_read","bytes_chunk","bytes_failed","bytes_read_cancel","bytes_release","piece","visibility"]},
      "Payload": {fields: [[1,"encoding","Payload.Encoding",0],[2,"data","bytes",0]], oneof: []},
      "Piece": {fields: [[1,"total_bytes","uint32",0],[2,"data","bytes",0]], oneof: []},
      "Error": {fields: [[1,"code","string",0],[2,"message","string",0],[3,"hint","string",0],[4,"retryable","bool",0],[5,"class","Error.Class",0],[6,"details","Payload",0],[7,"retry_after_ms","uint64",0]], oneof: []},
      "Limits": {fields: [[1,"max_message_bytes","uint32",0],[2,"max_frame_bytes","uint32",0],[3,"max_watch_keys","uint32",0],[4,"max_watch_key_bytes","uint32",0],[5,"max_participant_value_keys","uint32",0],[6,"max_participant_value_bytes","uint32",0],[7,"max_provider_requests","uint32",0],[8,"max_host_requests","uint32",0],[9,"max_ordered_backlog","uint32",0],[10,"max_bytes_connections","uint32",0],[11,"max_concurrent_reads","uint32",0],[12,"max_read_bytes","uint32",0],[13,"keepalive_interval_ms","uint32",0],[14,"keepalive_timeout_ms","uint32",0],[15,"coalesce_interval_ms","uint32",0]], oneof: []},
      "DispositionSet": {fields: [[1,"dispositions","Disposition",1]], oneof: []},
      "Contract": {fields: [[1,"version","string",0],[2,"extensions","Contract.ExtensionsEntry",2]], oneof: []},
      "Contract.ExtensionsEntry": {fields: [[1,"key","string",0],[2,"value","string",0]], oneof: []},
      "SurfaceDeclaration": {fields: [[1,"contract","string",0],[2,"requires","Contract",0],[3,"cardinality","SurfaceDeclaration.Cardinality",0],[4,"default_panel","string",0],[5,"panels","SurfaceDeclaration.Panel",1],[6,"schemas","SurfaceDeclaration.SchemasEntry",2]], oneof: []},
      "SurfaceDeclaration.Panel": {fields: [[1,"id","string",0],[2,"title","string",0],[3,"reads_focus","string",1],[4,"requests_focus","string",1]], oneof: []},
      "SurfaceDeclaration.SchemasEntry": {fields: [[1,"key","string",0],[2,"value","string",0]], oneof: []},
      "ViewMetadata": {fields: [[1,"labels","ViewMetadata.LabelsEntry",2],[2,"assets","ViewMetadata.AssetsEntry",2]], oneof: []},
      "ViewMetadata.LabelsEntry": {fields: [[1,"key","string",0],[2,"value","string",0]], oneof: []},
      "ViewMetadata.AssetsEntry": {fields: [[1,"key","string",0],[2,"value","BytesRef",0]], oneof: []},
      "BytesRef": {fields: [[1,"ref_id","string",0],[2,"media_type","string",0],[3,"size_bytes","uint64",0],[4,"url","string",0]], oneof: []},
      "SessionMetadata": {fields: [[1,"provider_slug","string",0],[2,"ui_kind_slug","string",0],[3,"session_id","string",0],[4,"declaration","SurfaceDeclaration",0],[5,"view","ViewMetadata",0],[6,"context","string",0]], oneof: []},
      "Hello": {fields: [[1,"protocol","Contract",0],[2,"participant_id","string",0],[3,"instance_id","string",0],[4,"viewer","Hello.Viewer",0],[5,"host","Hello.Host",0],[6,"bytes","Hello.Bytes",0]], oneof: ["viewer","host","bytes"]},
      "Hello.Participant": {fields: [[1,"last_received","uint64",0],[2,"watch","string",1],[3,"window_key","string",0],[4,"content","Payload",0],[5,"caller","Hello.Caller",0]], oneof: []},
      "Hello.Viewer": {fields: [[1,"participant","Hello.Participant",0],[2,"panel","string",0],[3,"locale","string",0],[4,"implements","Contract",0]], oneof: []},
      "Hello.Host": {fields: [[1,"participant","Hello.Participant",0],[2,"offer","HostOffer",0]], oneof: []},
      "Hello.Bytes": {fields: [], oneof: []},
      "Visibility": {fields: [[1,"state","Visibility.State",0]], oneof: []},
      "Welcome": {fields: [[1,"last_received","uint64",0],[2,"restarted","bool",0],[3,"remote","bool",0],[4,"metadata","SessionMetadata",0],[5,"limits","Limits",0],[6,"protocol","Contract",0]], oneof: []},
      "Synced": {fields: [], oneof: []},
      "Closed": {fields: [[1,"error","Error",0]], oneof: []},
      "Rejected": {fields: [[1,"error","Error",0],[2,"sequence","uint64",0]], oneof: []},
      "Ping": {fields: [], oneof: []},
      "Pong": {fields: [], oneof: []},
      "Ack": {fields: [[1,"sequence","uint64",0]], oneof: []},
      "Value": {fields: [[1,"key","string",0],[2,"version","uint64",0],[3,"cleared","bool",0],[4,"payload","Payload",0],[5,"watched","bool",0]], oneof: []},
      "Watch": {fields: [[1,"keys","string",1]], oneof: []},
      "Message": {fields: [[1,"payload","Payload",0]], oneof: []},
      "Restart": {fields: [], oneof: []},
      "Request": {fields: [[1,"request_id","string",0],[2,"provider","ProviderMethod",0],[3,"host","HostMethod",0]], oneof: ["provider","host"]},
      "ProviderMethod": {fields: [[1,"payload","Payload",0]], oneof: []},
      "HostMethod": {fields: [[1,"focus","FocusRequest",0],[2,"open_external","OpenExternalRequest",0]], oneof: ["focus","open_external"]},
      "FocusRequest": {fields: [[1,"values","FocusRequest.ValuesEntry",2],[2,"panel","string",0],[3,"disposition","Disposition",0]], oneof: []},
      "FocusRequest.ValuesEntry": {fields: [[1,"key","string",0],[2,"value","Payload",0]], oneof: []},
      "OpenExternalRequest": {fields: [[1,"url","string",0]], oneof: []},
      "RequestProgress": {fields: [[1,"request_id","string",0],[2,"payload","Payload",0]], oneof: []},
      "RequestResult": {fields: [[1,"request_id","string",0],[2,"provider","ProviderResult",0],[3,"host","HostResult",0],[4,"error","Error",0]], oneof: ["provider","host","error"]},
      "ProviderResult": {fields: [[1,"payload","Payload",0]], oneof: []},
      "HostResult": {fields: [[1,"focus","FocusResult",0],[2,"open_external","OpenExternalResult",0]], oneof: ["focus","open_external"]},
      "FocusResult": {fields: [[1,"accepted","bool",0]], oneof: []},
      "OpenExternalResult": {fields: [], oneof: []},
      "RequestCancel": {fields: [[1,"request_id","string",0]], oneof: []},
      "Focus": {fields: [[1,"values","Focus.ValuesEntry",2]], oneof: []},
      "Focus.ValuesEntry": {fields: [[1,"key","string",0],[2,"value","Payload",0]], oneof: []},
      "HostOffer": {fields: [[1,"focus","FocusOffer",0],[2,"open_external","OpenExternalOffer",0]], oneof: []},
      "FocusOffer": {fields: [[1,"dispositions","FocusOffer.DispositionsEntry",2]], oneof: []},
      "FocusOffer.DispositionsEntry": {fields: [[1,"key","string",0],[2,"value","DispositionSet",0]], oneof: []},
      "OpenExternalOffer": {fields: [], oneof: []},
      "Hosts": {fields: [[1,"offers","HostOffer",1]], oneof: []},
      "ParticipantActive": {fields: [], oneof: []},
      "BytesWanted": {fields: [], oneof: []},
      "BytesRead": {fields: [[1,"read_id","string",0],[2,"ref_id","string",0],[3,"offset","uint64",0],[4,"max_len","uint32",0]], oneof: []},
      "BytesChunk": {fields: [[1,"read_id","string",0],[2,"data","bytes",0],[3,"end","bool",0]], oneof: []},
      "BytesFailed": {fields: [[1,"read_id","string",0],[2,"error","Error",0]], oneof: []},
      "BytesReadCancel": {fields: [[1,"read_id","string",0]], oneof: []},
      "BytesRelease": {fields: [[1,"ref_id","string",0]], oneof: []},
    };
    const enums = {
      "Payload.Encoding": ["json","binary"],
      "Error.Class": ["internal","invalid","denied","not_found","conflict","too_large","unprocessable","unsupported","unavailable"],
      "SurfaceDeclaration.Cardinality": ["multiple","singleton"],
      "Hello.Caller": ["person","program"],
      "Visibility.State": ["unknown","visible","hidden"],
      "Disposition": ["default","new","background"],
    };
    // END GENERATED wire-schema
    /* Built on first use: a sandbox that loads the kernel without ever speaking
     * the wire has no reason to provide them. */
    let encoder = null;
    let decoder = null;

    function writeVarint(out, number) {
      if (!Number.isSafeInteger(number) || number < 0) throw new RangeError('wire: integer out of range');
      while (number >= 128) {
        out.push((number % 128) | 128);
        number = Math.floor(number / 128);
      }
      out.push(number);
    }

    function readVarint(bytes, cursor) {
      let result = 0;
      let factor = 1;
      for (let index = 0; index < 10; index += 1) {
        if (cursor.at >= bytes.length) throw new Error('wire: truncated varint');
        const byte = bytes[cursor.at];
        cursor.at += 1;
        result += (byte & 127) * factor;
        if (!Number.isSafeInteger(result)) throw new RangeError('wire: integer exceeds 2^53');
        if (!(byte & 128)) return result;
        factor *= 128;
      }
      throw new Error('wire: varint too long');
    }

    function writeDelimited(out, number, data) {
      writeVarint(out, number * 8 + 2);
      writeVarint(out, data.length);
      for (let at = 0; at < data.length; at += 1) out.push(data[at]);
    }

    /* The varint of a scalar or enum value; zero, the default, is not written. */
    function scalarNumber(fieldType, value) {
      if (enums[fieldType]) {
        const number = enums[fieldType].indexOf(value);
        return number < 0 ? 0 : number;
      }
      return fieldType === 'bool' ? (value ? 1 : 0) : value;
    }

    function encodeValue(fieldType, number, item, out) {
      if (fieldType === 'string' || fieldType === 'bytes') {
        const data = fieldType === 'string' ? (encoder || (encoder = new TextEncoder())).encode(item) : item;
        writeDelimited(out, number, data);
      } else if (schemas[fieldType]) {
        const inner = [];
        encodeMessage(fieldType, item, inner);
        writeDelimited(out, number, inner);
      } else {
        writeVarint(out, number * 8);
        writeVarint(out, scalarNumber(fieldType, item));
      }
    }

    function encodeMessage(type, object, out) {
      const schema = schemas[type];
      for (const [number, name, fieldType, label] of schema.fields) {
        const isOneof = schema.oneof.includes(name);
        if (isOneof && object.kind !== name) continue;
        const present = object[name];
        if (present === undefined || present === null) continue;
        if (label === 2) {
          // A map is a repeated entry message of `key` and `value`.
          for (const key of Object.keys(present)) encodeValue(fieldType, number, {key, value: present[key]}, out);
        } else if (label === 1) {
          const scalar = !schemas[fieldType] && fieldType !== 'string' && fieldType !== 'bytes';
          if (scalar) {
            // Repeated scalars are packed, as every proto3 encoder writes them.
            const packed = [];
            for (const item of present) writeVarint(packed, scalarNumber(fieldType, item));
            if (packed.length > 0) writeDelimited(out, number, packed);
          } else {
            for (const item of present) encodeValue(fieldType, number, item, out);
          }
        } else if (fieldType === 'string' || fieldType === 'bytes') {
          if (present.length > 0) encodeValue(fieldType, number, present, out);
        } else if (schemas[fieldType]) {
          encodeValue(fieldType, number, present, out);
        } else if (scalarNumber(fieldType, present)) {
          encodeValue(fieldType, number, present, out);
        }
      }
    }

    function skip(bytes, cursor, wireType, end) {
      if (wireType === 0) readVarint(bytes, cursor);
      else if (wireType === 1) cursor.at += 8;
      else if (wireType === 5) cursor.at += 4;
      else if (wireType === 2) {
        const length = readVarint(bytes, cursor);
        cursor.at += length;
      }
      else throw new Error('wire: unsupported wire type ' + wireType);
      if (cursor.at > end) throw new Error('wire: truncated field');
    }

    /* A varint as its field's value; `undefined` for an enum number the table
     * does not know. */
    function scalarValue(fieldType, raw) {
      if (enums[fieldType]) return enums[fieldType][raw];
      return fieldType === 'bool' ? raw !== 0 : raw;
    }

    /* What a map entry holds when its value was the default and left off. */
    function emptyOf(fieldType) {
      if (schemas[fieldType]) return decodeMessage(fieldType, new Uint8Array(0), 0, 0);
      if (enums[fieldType]) return enums[fieldType][0];
      if (fieldType === 'string') return '';
      if (fieldType === 'bytes') return new Uint8Array(0);
      return fieldType === 'bool' ? false : 0;
    }

    function decodeMessage(type, bytes, start, end) {
      const schema = schemas[type];
      const object = {};
      if (type === 'Payload') {
        object.encoding = 'json';
        object.data = new Uint8Array(0);
      }
      const cursor = {at: start};
      while (cursor.at < end) {
        const tag = readVarint(bytes, cursor);
        const number = Math.floor(tag / 8);
        const wireType = tag % 8;
        const field = schema.fields.find(candidate => candidate[0] === number);
        const [, name, fieldType, label] = field || [];
        const scalar = field && !schemas[fieldType] && fieldType !== 'string' && fieldType !== 'bytes';
        const packed = scalar && label === 1 && wireType === 2;
        if (!field || (!packed && (wireType === 2) === scalar) || (wireType !== 0 && wireType !== 2)) {
          skip(bytes, cursor, wireType, end);
          continue;
        }
        if (packed) {
          const length = readVarint(bytes, cursor);
          const stop = cursor.at + length;
          if (stop > end) throw new Error('wire: truncated field');
          const list = object[name] || (object[name] = []);
          while (cursor.at < stop) {
            const value = scalarValue(fieldType, readVarint(bytes, cursor));
            if (value !== undefined) list.push(value);
          }
          if (cursor.at !== stop) throw new Error('wire: truncated field');
          continue;
        }
        let value;
        if (scalar) {
          value = scalarValue(fieldType, readVarint(bytes, cursor));
        } else {
          const length = readVarint(bytes, cursor);
          const stop = cursor.at + length;
          if (stop > end) throw new Error('wire: truncated field');
          if (fieldType === 'string') value = (decoder || (decoder = new TextDecoder())).decode(bytes.subarray(cursor.at, stop));
          else if (fieldType === 'bytes') value = bytes.slice(cursor.at, stop);
          else value = decodeMessage(fieldType, bytes, cursor.at, stop);
          cursor.at = stop;
        }
        if (label === 2) {
          const map = object[name] || (object[name] = {});
          map[value.key ?? ''] = value.value !== undefined ? value.value : emptyOf(schemas[fieldType].fields[1][2]);
          continue;
        }
        if (value === undefined) {
          delete object[name];
        } else if (label === 1) {
          (object[name] || (object[name] = [])).push(value);
        } else {
          object[name] = value;
        }
        if (schema.oneof.includes(name)) object.kind = name;
      }
      return object;
    }

    return {
      /* Frames to one batch: the content of one WebSocket binary message. */
      encodeBatch(frames) {
        const out = [];
        for (const frame of frames) {
          const inner = [];
          encodeMessage('Frame', frame, inner);
          writeDelimited(out, 1, inner);
        }
        return Uint8Array.from(out);
      },
      /* One batch to frames. A frame of a kind this table lacks decodes with
       * its sequence and no `kind`. */
      decodeBatch(bytes) {
        return decodeMessage('Batch', bytes, 0, bytes.length).frames || [];
      },
    };
  })();

  /* The path the browser was actually given, ending in a slash so a relative
   * reference resolves inside the session rather than above it. Every URL below
   * is built from this, which is what keeps a request under this session's own
   * credential without the page ever seeing that credential. */
  const {panel, locale, status, connection, frame, place, list} = afuiWidgets;
  const sessionRoot = location.pathname.endsWith('/')
    ? location.pathname
    : location.pathname + '/';

  /* The key that marks this page as the local window AFUI itself opened.
   *
   * AFUI opens its own window on the session URL with the key in the
   * fragment, which no server, proxy or log ever sees. A page reached any
   * other way — a link, a remote view, a Provider's own listener reached from
   * another machine — has none, and the runtime treats it as remote. The key
   * moves into this tab's session storage and out of the address at once, so
   * a reload keeps it and nothing the page later copies from the address
   * carries it along. */
  const windowKey = (function () {
    const storageName = 'afui-window-key:' + sessionRoot;
    const pattern = /(^#|&)afui-window=([0-9a-f]{64})(?=&|$)/;
    const match = pattern.exec(location.hash);
    if (!match) {
      try { return sessionStorage.getItem(storageName); } catch (_failure) { return null; }
    }
    try { sessionStorage.setItem(storageName, match[2]); } catch (_failure) {}
    const rest = location.hash.replace(pattern, match[1] === '#' ? '#' : '').replace(/^#&/, '#');
    try {
      history.replaceState(history.state, '', location.pathname + location.search + (rest === '#' ? '' : rest));
    } catch (_failure) {}
    return match[2];
  })();

  function url(path) {
    return sessionRoot + String(path).replace(/^\//, '');
  }

  function socketUrl(path) {
    const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
    return scheme + '//' + location.host + url(path);
  }

  /* The fixed opaque key grammar in the AFUI session specification. */
  function isConnectionId(name) {
    return typeof name === "string" && name.length > 0 && new TextEncoder().encode(name).length <= 256 && !/[\u0000-\u0020\u007f-\u009f\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ud800-\udfff]/u.test(name);
  }

  /* This page's participant identity: who the runtime says is connected.
   *
   * It lives in this tab's session storage, beside the window key, so a reload
   * of the same tab is the same viewer and the runtime can tell "the same
   * person came back" from "someone else opened the link". The fragment is
   * the page's own and is never written for it. Where storage is unavailable
   * the page keeps the identity it generated for as long as it lives and is a
   * new viewer after a reload. */
  const participantId = (function () {
    const storageName = 'afui-viewer:' + sessionRoot;
    try {
      const stored = sessionStorage.getItem(storageName);
      if (isConnectionId(stored)) return stored;
    } catch (_failure) {}
    const browserCrypto = globalThis.crypto;
    const fresh = browserCrypto && typeof browserCrypto.randomUUID === 'function'
      ? browserCrypto.randomUUID()
      : 'p' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 12);
    try { sessionStorage.setItem(storageName, fresh); } catch (_failure) {}
    return fresh;
  })();


  /* Controls that must not be pressed twice while something is in flight.
   *
   * `aria-disabled` as well as `disabled`, because a control that is not a
   * `<button>` — a link a template chose to style as one — takes only the
   * first, and a person using a screen reader is told either way. */
  function inFlight(elements) {
    const controls = Array.from(elements || []);
    let previous = null;
    return {
      begin() {
        if (previous) return;
        previous = controls.map(control => ({
          control,
          ariaDisabled: control.getAttribute('aria-disabled'),
          disabled: control.disabled,
        }));
        for (const {control} of previous) {
          control.setAttribute('aria-disabled', 'true');
          if ('disabled' in control) control.disabled = true;
        }
      },
      end() {
        if (!previous) return;
        for (const {control, ariaDisabled, disabled} of previous) {
          if (ariaDisabled === null) control.removeAttribute('aria-disabled');
          else control.setAttribute('aria-disabled', ariaDisabled);
          if ('disabled' in control) control.disabled = disabled;
        }
        previous = null;
      },
    };
  }

  /* A decide page's controls, bound to the session's request channel.
   *
   * `binding` is what the Provider declared server-side (`UiDecisions` in
   * Rust): `{attribute, status_attribute?, decisions: {declared: {payload,
   * pending_text?}}}`. It reaches this call only through the Provider's own
   * nonce'd script, so a frontend chooses which declarations its page carries
   * and where, and never what one does.
   *
   * The rules every decide page needs, once:
   * - exact match: a control is bound only when its declaration is one the
   *   Provider declared, so `approve-all` is bound to nothing rather than to
   *   the nearest thing;
   * - one answer: a press while another is in flight does nothing, and once
   *   the Provider accepts one, no other is sent;
   * - every control is disabled the moment one is pressed, and `<body>` says
   *   which declaration is pending, for a stylesheet or a test;
   * - the status element, when the Provider named one, shows the Provider's
   *   pending words, and only those.
   *
   * A request the Provider refuses is not an answer: the controls come back,
   * and the refusal's message goes to the status element. Resolves to
   * `{declared, result}` once the Provider accepts an answer. */
  function decide(client, binding) {
    const attributeName = /^[a-z][a-z0-9-]*[a-z0-9]$/;
    const decisions = binding && binding.decisions;
    if (!binding || !attributeName.test(binding.attribute || '') || !decisions || typeof decisions !== 'object'
      || (binding.status_attribute != null && !attributeName.test(binding.status_attribute))) {
      throw runtimeFailure('ui_decisions_invalid', 'the decision binding is not one UiDecisions produces');
    }
    const controls = Array.from(document.querySelectorAll('[' + binding.attribute + ']'));
    const line = binding.status_attribute ? document.querySelector('[' + binding.status_attribute + ']') : null;
    const flight = inFlight(controls);
    let pending = false;
    let decided = false;
    return new Promise(resolve => {
      for (const control of controls) {
        const declared = control.getAttribute(binding.attribute);
        if (!Object.prototype.hasOwnProperty.call(decisions, declared)) continue;
        const decision = decisions[declared];
        control.addEventListener('click', event => {
          event.preventDefault();
          if (pending || decided) return;
          pending = true;
          flight.begin();
          if (document.body) document.body.dataset.afuiDecisionPending = declared;
          if (line && typeof decision.pending_text === 'string') line.textContent = decision.pending_text;
          client.request(decision.payload).then(result => {
            decided = true;
            resolve({declared, result});
          }, failure => {
            pending = false;
            if (document.body) delete document.body.dataset.afuiDecisionPending;
            if (line) line.textContent = failure && typeof failure.message === 'string' ? failure.message : '';
            flight.end();
          });
        });
      }
    });
  }

  function randomId(prefix) {
    const browserCrypto = globalThis.crypto;
    if (browserCrypto && typeof browserCrypto.randomUUID === 'function') {
      return prefix + browserCrypto.randomUUID().replace(/-/g, '');
    }
    let id = prefix;
    while (id.length < 33) id += Math.random().toString(16).slice(2);
    return id.slice(0, 33);
  }

  function isBytes(value) {
    return Object.prototype.toString.call(value) === '[object Uint8Array]';
  }

    // BEGIN GENERATED error-codes: scripts/test.sh generate
    const errorCodes = {
      "ui_action_encode_failed": {class: "invalid", retryable: false},
      "ui_backlog_full": {class: "unavailable", retryable: true},
      "ui_bytes_connection_lost": {class: "unavailable", retryable: true},
      "ui_bytes_media_type_denied": {class: "denied", retryable: false},
      "ui_bytes_not_found": {class: "not_found", retryable: false},
      "ui_bytes_offset_expired": {class: "not_found", retryable: false},
      "ui_bytes_range_invalid": {class: "invalid", retryable: false},
      "ui_bytes_reference_invalid": {class: "invalid", retryable: false},
      "ui_bytes_source_gone": {class: "unavailable", retryable: false},
      "ui_client_id_invalid": {class: "invalid", retryable: false},
      "ui_contract_unsupported": {class: "unsupported", retryable: false},
      "ui_control_no_lapse": {class: "conflict", retryable: false},
      "ui_control_reply_invalid": {class: "internal", retryable: false},
      "ui_control_session_unknown": {class: "not_found", retryable: false},
      "ui_control_timeout": {class: "unavailable", retryable: false},
      "ui_control_upstream_failed": {class: "unavailable", retryable: false},
      "ui_decision_undeclared": {class: "invalid", retryable: false},
      "ui_decisions_invalid": {class: "invalid", retryable: false},
      "ui_edit_unsendable": {class: "unavailable", retryable: false},
      "ui_focus_invalid": {class: "invalid", retryable: false},
      "ui_frame_too_large": {class: "too_large", retryable: false},
      "ui_implements_required": {class: "invalid", retryable: false},
      "ui_instance_mismatch": {class: "invalid", retryable: false},
      "ui_keepalive_timeout": {class: "unavailable", retryable: true},
      "ui_key_audience": {class: "conflict", retryable: false},
      "ui_limit_exceeded": {class: "too_large", retryable: false},
      "ui_open_external_failed": {class: "unavailable", retryable: false},
      "ui_open_external_url_invalid": {class: "invalid", retryable: false},
      "ui_panel_undeclared": {class: "not_found", retryable: false},
      "ui_participant_left": {class: "unavailable", retryable: false},
      "ui_participant_replaced": {class: "conflict", retryable: false},
      "ui_participant_unknown": {class: "not_found", retryable: false},
      "ui_payload_invalid": {class: "invalid", retryable: false},
      "ui_protocol_invalid": {class: "invalid", retryable: false},
      "ui_protocol_unrecognized": {class: "unsupported", retryable: false},
      "ui_protocol_unsupported": {class: "unsupported", retryable: false},
      "ui_random_unavailable": {class: "internal", retryable: false},
      "ui_reads_full": {class: "unavailable", retryable: true},
      "ui_request_abandoned": {class: "internal", retryable: false},
      "ui_request_cancelled": {class: "unavailable", retryable: false},
      "ui_request_failed": {class: "internal", retryable: false},
      "ui_request_interrupted": {class: "unavailable", retryable: false},
      "ui_request_timeout": {class: "unavailable", retryable: false},
      "ui_request_unhandled": {class: "unsupported", retryable: false},
      "ui_request_unsupported": {class: "unsupported", retryable: false},
      "ui_requests_full": {class: "unavailable", retryable: true},
      "ui_runtime_closed": {class: "unavailable", retryable: false},
      "ui_runtime_missing": {class: "internal", retryable: false},
      "ui_runtime_url_invalid": {class: "invalid", retryable: false},
      "ui_session_already_settled": {class: "conflict", retryable: false},
      "ui_session_end_failed": {class: "unavailable", retryable: false},
      "ui_session_ended": {class: "unavailable", retryable: false},
      "ui_session_hello_failed": {class: "unavailable", retryable: false},
      "ui_session_sync_failed": {class: "unavailable", retryable: false},
      "ui_tcp_connect_failed": {class: "unavailable", retryable: false},
      "ui_tcp_connect_timeout": {class: "unavailable", retryable: false},
      "ui_value_key_invalid": {class: "invalid", retryable: false},
      "ui_websocket_upgrade_failed": {class: "unavailable", retryable: false},
      "ui_websocket_upgrade_timeout": {class: "unavailable", retryable: false},
    };
    // END GENERATED error-codes

  function runtimeError(code, message) {
    if (!Object.hasOwn(errorCodes, code)) throw new TypeError('unknown runtime error code: ' + code);
    return {code, message, ...errorCodes[code]};
  }

  /* Every failure the kernel hands a page has one shape, the session
   * protocol's `Error`: `code`, `message`, `hint` (null for none), `retryable`,
   * `class` (`internal` unless said otherwise), `details` (null for none) and
   * `retry_after_ms` (null for no advice). One the kernel makes itself fills the
   * same fields. */
  function runtimeFailure(code, message, extra) {
    const failure = new Error(message);
    const fields = extra && Object.hasOwn(extra, 'class') ? {code, ...extra} : {...runtimeError(code, message), ...extra};
    return Object.assign(failure, {hint: null, details: null, retry_after_ms: null}, fields);
  }

  /* The complete AFUI session runtime.
   *
   * A Provider supplies only values, messages and request handlers. This client
   * owns the one binary socket, reconnect, the ordered path with its
   * acknowledgements and replay, versioned values, request ids and
   * cancellation, and byte transfer. `live` is only reported once the runtime
   * has said the values it holds for this page are complete, so a page never
   * needs a separate recovery branch after a reconnect.
   *
   * The instance identity is made once per `connect` call and lives only in
   * this closure: a reload is a new instance, and the runtime treats what the
   * old one held as gone. */
  function connect(handlers) {
    const settings = handlers || {};
    // The session protocol contract this kernel implements: version 2.0 and
    // no extension. The runtime refuses a hello it does not satisfy.
    const protocol = {version: '2.0'};
    const instanceId = randomId('i');
    const limits = {
      max_message_bytes: 1024 * 1024,
      max_frame_bytes: 16 * 1024 * 1024,
      max_watch_keys: 1024,
      max_watch_key_bytes: 4096,
      max_participant_value_keys: 16,
      max_participant_value_bytes: 4096,
      max_provider_requests: 32,
      max_host_requests: 32,
      max_ordered_backlog: 128,
      max_bytes_connections: 4,
      max_concurrent_reads: 16,
      max_read_bytes: 256 * 1024,
      keepalive_interval_ms: 15000,
      keepalive_timeout_ms: 45000,
      coalesce_interval_ms: 16,
    };
    const textEncoder = () => new TextEncoder();
    let socket = null;
    let welcomed = false;
    let live = false;
    let stopped = false;
    let reconnectTimer = null;
    let reconnectDelayMs = 100;
    let connectionState = 'connecting';
    let lastSent = 0;
    let lastReceived = 0;
    let keepaliveTimer = null;

    // The ordered path: what this page sent and the runtime has not
    // acknowledged, and how far the runtime's frames have been received. A
    // frame over `max_message_bytes` travels in pieces: each entry is one frame
    // as the pieces of it not yet acknowledged, and the backlog counts entries.
    // `downPartial` is a frame of the runtime's whose payload is still arriving.
    let upSequence = 0;
    let upEntries = []; // {kind, sequence of the first piece, pieces}
    let downLast = 0;
    let downPartial = null; // {frame, chunks, size}
    let ackDirty = false;
    let ackTimer = null;

    // Downlink values and the sync in progress. Shared values (for every
    // participant or this one) and watched values (for the participants watching a key)
    // are separate namespaces: one key may hold a value in each.
    const held = new Map(); // key -> {version, payload, cleared}
    const heldWatched = new Map(); // key -> {version, payload, cleared}
    let syncing = false;
    let syncSeen = new Set();
    let syncSeenWatched = new Set();

    // What this page is showing. Several unrelated parts of a page register
    // watches; the wire carries one merged set.
    const watchers = new Map(); // key -> Set<{handler}>
    let watchTimer = null;
    let watchDirty = false;
    let helloWatch = '';

    // What this page tells the runtime: values only the latest of matters.
    const upValues = new Map(); // key -> {version, payload, cleared}
    const dirtyValues = new Set();
    let valueVersion = 0;
    let valueTimer = null;

    // Requests this page opened, to the Provider or to a host: one lifecycle
    // for both. They travel on the ordered path, so a reconnect of this
    // instance delivers each once and keeps it open; when the runtime started
    // over instead, each ends with `ui_request_interrupted` and none is sent
    // again, so nothing it may have acted on is asked twice.
    let requestSequence = 0;
    const pending = new Map(); // request id -> {resolve, reject, onProgress, settle}
    // A welcome came before: a later one that says `restarted` means the
    // runtime lost what it held for this instance.
    let welcomedBefore = false;
    let lastInputSentAt = 0;

    const debug = settings.debug === true;

    function describeFrame(frame) {
      const name = frame.kind || 'unknown';
      const body = frame[name];
      const parts = [name];
      if (frame.sequence) parts.push('seq=' + frame.sequence);
      if (body && typeof body === 'object') {
        for (const field of Object.keys(body)) {
          const value = body[field];
          if (field === 'payload' && value) {
            parts.push(value.encoding === 'binary'
              ? 'payload=<' + value.data.length + ' bytes>'
              : 'payload=' + new TextDecoder().decode(value.data));
          } else if (isBytes(value)) {
            parts.push(field + '=<' + value.length + ' bytes>');
          } else if (typeof value !== 'object') {
            parts.push(field + '=' + value);
          }
        }
      }
      return parts.join(' ');
    }

    function trace(direction, frames) {
      if (!debug) return;
      for (const frame of frames) console.debug('afui ' + direction + ' ' + describeFrame(frame));
    }

    function onInputActivity(event) {
      if (!event || !event.isTrusted) return;
      if (!live || !socket || socket.readyState !== WebSocket.OPEN) return;
      const now = Date.now();
      if (now - lastInputSentAt < 10000) return;
      lastInputSentAt = now;
      transmit([{kind: 'participant_active', participant_active: {}}]);
    }

    if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
      document.addEventListener('keydown', onInputActivity, true);
      document.addEventListener('pointerdown', onInputActivity, true);
    }

    /* `{state, error}`; `error` is given with `closed`, and only then: why the
     * runtime will not reconnect, in the one shape every failure has (`code`,
     * `message`, `hint`, `retryable`, `class`, `details`, `retry_after_ms`). A
     * connection the hosting session declined carries the structured detail of
     * what it lacks in `details`. Scripts in the same window that cannot reach
     * this runtime's callbacks read the same object from
     * `afui:connection-state`. */
    function setConnectionState(next, error) {
      if (connectionState === next) return;
      connectionState = next;
      const update = next === 'closed' ? {state: next, error} : {state: next};
      if (settings.onConnectionState) settings.onConnectionState({...update});
      if (typeof window !== "undefined" && typeof window.dispatchEvent === "function" && typeof CustomEvent === "function") {
        window.dispatchEvent(new CustomEvent("afui:connection-state", {detail: {...update}}));
      }
    }

    function jsonPayload(value) {
      const encoded = JSON.stringify(value === undefined ? null : value);
      if (typeof encoded !== 'string') throw new Error('not_json');
      return {encoding: 'json', data: textEncoder().encode(encoded)};
    }

    function payloadOf(value) {
      if (isBytes(value)) return {encoding: 'binary', data: value};
      try {
        return jsonPayload(value);
      } catch (_failure) {
        throw runtimeFailure('ui_action_encode_failed', 'the payload could not be encoded as JSON');
      }
    }

    function valueOf(payload) {
      if (!payload) return null;
      if (payload.encoding === 'binary') return payload.data;
      if (!payload.data || payload.data.length === 0) return null;
      try {
        return JSON.parse(new TextDecoder().decode(payload.data));
      } catch (_failure) {
        return null;
      }
    }

    function writeBatch(frames) {
      if (!socket || socket.readyState !== WebSocket.OPEN) return false;
      trace('>', frames);
      socket.send(wire.encodeBatch(frames));
      lastSent = Date.now();
      return true;
    }

    /* Frames to the runtime, with the pending acknowledgement riding along.
     * Nothing but the hello goes before the welcome. */
    function transmit(frames) {
      if (!welcomed) return false;
      let out = frames;
      if (ackDirty) {
        out = [{kind: 'ack', ack: {sequence: downLast}}, ...frames];
        ackDirty = false;
        if (ackTimer !== null) clearTimeout(ackTimer);
        ackTimer = null;
      }
      if (out.length === 0) return true;
      return writeBatch(out);
    }

    function scheduleAck() {
      ackDirty = true;
      if (ackTimer === null) {
        ackTimer = setTimeout(() => {
          ackTimer = null;
          if (ackDirty) transmit([]);
        }, 50);
      }
    }

    function flushWatch() {
      watchTimer = null;
      if (!welcomed || !watchDirty) return;
      watchDirty = false;
      transmit([{kind: 'watch', watch: {keys: [...watchers.keys()]}}]);
    }

    function scheduleWatch() {
      watchDirty = true;
      if (watchTimer === null) watchTimer = setTimeout(flushWatch, 0);
    }

    function backlogFull() {
      return runtimeFailure('ui_backlog_full', 'the runtime has not acknowledged the earlier messages yet');
    }

    const PIECE_SLACK = 64;

    function split(frame) {
      const data = wire.encodeBatch([{...frame, sequence: 0}]);
      if (data.length > limits.max_frame_bytes || data.length > 0xFFFFFFFF) {
        throw runtimeFailure('ui_frame_too_large', 'the frame exceeds max_frame_bytes');
      }
      const max = limits.max_message_bytes;
      if (wire.encodeBatch([frame]).length <= max) return [frame];
      const size = Math.max(1, max - PIECE_SLACK);
      const pieces = [];
      for (let at = 0; at < data.length; at += size) {
        pieces.push({
          kind: 'piece',
          piece: {total_bytes: at === 0 ? data.length : 0, data: data.subarray(at, at + size)},
        });
      }
      return pieces;
    }

    // Hold partial batches across a resume and deliver each completed frame once.
    function assemble(frame) {
      if (frame.kind !== 'piece') {
        downPartial = null;
        return frame;
      }
      const {total_bytes: total, data = new Uint8Array(0)} = frame.piece || {};
      if (total) {
        downPartial = null;
        if (total > limits.max_frame_bytes) return null;
        downPartial = {total, size: 0, chunks: [], sequence: frame.sequence};
      }
      const partial = downPartial;
      if (!partial) return null;
      if (data.length > partial.total - partial.size) {
        downPartial = null;
        return null;
      }
      partial.chunks.push(data);
      partial.size += data.length;
      if (partial.size < partial.total) return null;
      downPartial = null;
      const whole = new Uint8Array(partial.total);
      let at = 0;
      for (const chunk of partial.chunks) {
        whole.set(chunk, at);
        at += chunk.length;
      }
      try {
        const [inner, ...rest] = wire.decodeBatch(whole);
        if (!inner || rest.length || inner.sequence || inner.kind === 'piece') return null;
        return {...inner, sequence: partial.sequence};
      } catch {
        return null;
      }
    }

    /* Forget every piece the runtime acknowledged. */
    function acknowledged(last) {
      for (const entry of upEntries) entry.pieces = entry.pieces.filter(piece => piece.sequence > last);
      upEntries = upEntries.filter(entry => entry.pieces.length > 0);
    }

    /* One frame on the ordered path. `limited` frames (messages, new requests)
     * are refused while the backlog is full; answers, progress and
     * cancellation never are, because refusing them would strand a request. A
     * frame over `max_message_bytes` goes in pieces, each its own message. */
    function sendOrdered(body, limited) {
      if (limited && upEntries.length >= limits.max_ordered_backlog) throw backlogFull();
      // Measured at the largest sequence the page can number, so a piece fits whatever it is numbered.
      const pieces = split(Object.assign({sequence: Number.MAX_SAFE_INTEGER}, body));
      for (const piece of pieces) {
        upSequence += 1;
        piece.sequence = upSequence;
      }
      upEntries.push({kind: body.kind, sequence: pieces[0].sequence, pieces});
      if (!welcomed) return;
      // A watch change made before this frame is on the wire ahead of it.
      if (watchTimer !== null) {
        clearTimeout(watchTimer);
        flushWatch();
      }
      for (const piece of pieces) transmit([piece]);
    }

    /* A wire `Error` as the failure a page sees. */
    function failure(error, fallbackCode, fallbackMessage) {
      const body = error || {};
      return runtimeFailure(body.code || fallbackCode || 'ui_request_failed', body.message || fallbackMessage || 'the request failed', {
        hint: body.hint || null,
        retryable: body.retryable === true,
        class: body.class || 'internal',
        details: body.details ? valueOf(body.details) : null,
        retry_after_ms: body.retry_after_ms || null,
      });
    }

    /* What a page's handler threw, as a wire `Error`. */
    function wireError(thrown) {
      const error = thrown || {};
      const message = typeof error.message === 'string' ? error.message : 'the request failed';
      if (typeof error.code !== 'string') return runtimeError('ui_request_failed', message);
      const out = {
        code: error.code,
        message,
        hint: typeof error.hint === 'string' ? error.hint : '',
        retryable: error.retryable === true,
      };
      if (typeof error.class === 'string') out.class = error.class;
      if (error.details !== undefined && error.details !== null) {
        try { out.details = jsonPayload(error.details); } catch (_failure) {}
      }
      if (Number.isSafeInteger(error.retry_after_ms) && error.retry_after_ms > 0) out.retry_after_ms = error.retry_after_ms;
      return out;
    }

    /* Requests the Provider asked this page, answered once each.
     *
     * An answer is kept for the last 64 requests so one that arrives again gets
     * the same answer without running the handler twice. */
    const answered = new Map();
    const answering = new Map(); // request id -> AbortController
    const answeredLimit = 64;

    function answerWith(requestId, body) {
      try {
        sendOrdered(body, false);
      } catch (error) {
        if (error.code !== 'ui_frame_too_large') throw error;
        body = {kind: 'request_result', request_result: {
          request_id: requestId, kind: 'error', error: wireError(error),
        }};
        sendOrdered(body, false);
      }
      answered.set(requestId, body);
      if (answered.size > answeredLimit) answered.delete(answered.keys().next().value);
    }

    function handleRequest(open) {
      const requestId = open.request_id;
      if (typeof requestId !== 'string') return;
      const known = answered.get(requestId);
      if (known) {
        sendOrdered(known, false);
        return;
      }
      if (answering.has(requestId)) return;
      if (typeof settings.onRequest !== 'function') {
        answerWith(requestId, {kind: 'request_result', request_result: {
          request_id: requestId,
          kind: 'error',
          error: runtimeError('ui_request_unhandled', 'this page does not answer requests'),
        }});
        return;
      }
      const controller = new AbortController();
      answering.set(requestId, controller);
      const progress = value => {
        if (controller.signal.aborted || stopped) return;
        sendOrdered({kind: 'request_progress', request_progress: {
          request_id: requestId,
          payload: payloadOf(value),
        }}, false);
      };
      Promise.resolve()
        .then(() => settings.onRequest(valueOf(open.provider.payload), {request_id: requestId, signal: controller.signal, progress}))
        .then(
          value => {
            if (controller.signal.aborted) return;
            answerWith(requestId, {kind: 'request_result', request_result: {
              request_id: requestId,
              kind: 'provider',
              provider: {payload: payloadOf(value)},
            }});
          },
          error => {
            if (controller.signal.aborted) return;
            answerWith(requestId, {kind: 'request_result', request_result: {
              request_id: requestId,
              kind: 'error',
              error: wireError(error),
            }});
          },
        )
        .finally(() => answering.delete(requestId));
    }

    function notifyValue(watched, key, value, version) {
      if (watched) {
        const entries = watchers.get(key);
        if (entries) {
          // Copied first: a handler may cancel its own registration.
          for (const entry of [...entries]) entry.handler(value, {version});
        }
      } else if (settings.onValue) {
        settings.onValue(key, value, {version});
      }
    }

    function receiveValue(body) {
      // Protobuf omits a string field with the default empty value.
      const key = body.key ?? '';
      if (typeof key !== 'string') return;
      const watched = body.watched === true;
      const store = watched ? heldWatched : held;
      if (syncing) (watched ? syncSeenWatched : syncSeen).add(key);
      const version = body.version || 0;
      const known = store.get(key);
      if (known && version <= known.version) return;
      if (body.cleared) {
        store.set(key, {version, payload: undefined, cleared: true});
        if (known && !known.cleared) notifyValue(watched, key, undefined, version);
        return;
      }
      const payload = valueOf(body.payload);
      store.set(key, {version, payload, cleared: false});
      notifyValue(watched, key, payload, version);
    }

    function finishSync() {
      syncing = false;
      const seen = syncSeen;
      const seenWatched = syncSeenWatched;
      syncSeen = new Set();
      syncSeenWatched = new Set();
      for (const [watched, store, saw] of [[false, held, seen], [true, heldWatched, seenWatched]]) {
        for (const [key, entry] of [...store]) {
          if (entry.cleared || saw.has(key)) continue;
          store.set(key, {version: entry.version, payload: undefined, cleared: true});
          notifyValue(watched, key, undefined, entry.version);
        }
      }
    }

    function watchKey(key, handler) {
      if (typeof key !== 'string') throw new TypeError('a watch key must be a string');
      if (typeof handler !== 'function') throw new TypeError('a watch handler must be a function');
      if (textEncoder().encode(key).length > limits.max_watch_key_bytes) {
        throw new RangeError('a watch key may be at most ' + limits.max_watch_key_bytes + ' bytes');
      }
      const known = watchers.get(key);
      if (!known && watchers.size >= limits.max_watch_keys) {
        throw new RangeError('a page may watch at most ' + limits.max_watch_keys + ' keys');
      }
      const entry = {handler};
      if (known) known.add(entry);
      else watchers.set(key, new Set([entry]));
      if (!known) scheduleWatch();
      const current = heldWatched.get(key);
      if (current && !current.cleared) {
        setTimeout(() => {
          if (watchers.get(key)?.has(entry)) handler(current.payload, {version: current.version});
        }, 0);
      }
      return () => {
        const entries = watchers.get(key);
        if (!entries || !entries.delete(entry)) return;
        if (entries.size === 0) {
          watchers.delete(key);
          heldWatched.delete(key);
          scheduleWatch();
        }
      };
    }

    function flushValues() {
      valueTimer = null;
      // Not welcomed: the welcome sends every value again.
      if (!welcomed || !socket || socket.readyState !== WebSocket.OPEN) return;
      if (socket.bufferedAmount > 262144) {
        scheduleValues();
        return;
      }
      const frames = [];
      for (const key of dirtyValues) {
        const entry = upValues.get(key);
        if (entry) frames.push(valueFrame(key, entry));
      }
      dirtyValues.clear();
      if (frames.length > 0) transmit(frames);
    }

    function valueFrame(key, entry) {
      return {kind: 'value', value: entry.cleared
        ? {key, version: entry.version, cleared: true}
        : {key, version: entry.version, payload: entry.payload}};
    }

    function scheduleValues() {
      if (valueTimer === null) valueTimer = setTimeout(flushValues, limits.coalesce_interval_ms);
    }

    function takePending(map, id) {
      const waiting = map.get(id);
      if (map.delete(id)) waiting.cleanup?.();
      return waiting;
    }

    function failPending(error) {
      for (const id of [...pending.keys()]) takePending(pending, id).reject(error);
    }

    const requestKinds = new Set(['request', 'request_progress', 'request_result', 'request_cancel']);

    /* The runtime lost what it held for this instance: it numbers its frames
     * from the start, and no request open at either end will be answered.
     * Each ends with `ui_request_interrupted`, and none is sent again. */
    function startedOver() {
      downLast = 0;
      downPartial = null;
      upEntries = upEntries.filter(entry => !requestKinds.has(entry.kind));
      failPending(runtimeFailure('ui_request_interrupted', 'the session started over before answering; the request was not sent again'));
      for (const [, controller] of answering) controller.abort();
      answering.clear();
      answered.clear();
    }

    /* Open a request, to the Provider or to a host; `method` is the request's
     * `provider` or `host` member, and `settle` reads the answer out of the
     * result's member of the same kind. */
    function openRequest(method, settle, options) {
      if (stopped) return Promise.reject(runtimeFailure('ui_runtime_closed', 'the UI runtime is closed'));
      const requestOptions = options || {};
      const signal = requestOptions.signal;
      if (signal && signal.aborted) {
        return Promise.reject(runtimeFailure('ui_request_cancelled', 'the request was cancelled'));
      }
      requestSequence += 1;
      const requestId = 'r' + requestSequence;
      return new Promise((resolve, reject) => {
        try {
          sendOrdered({kind: 'request', request: {request_id: requestId, ...method}}, true);
        } catch (error) {
          reject(error);
          return;
        }
        const abort = () => {
          if (!takePending(pending, requestId)) return;
          sendOrdered({kind: 'request_cancel', request_cancel: {request_id: requestId}}, false);
          reject(runtimeFailure('ui_request_cancelled', 'the request was cancelled'));
        };
        pending.set(requestId, {
          resolve, reject, settle, onProgress: requestOptions.onProgress,
          cleanup: () => signal?.removeEventListener('abort', abort),
        });
        signal?.addEventListener('abort', abort, {once: true});
      });
    }

    /* Ask a host: `name` is a host method (a field of the session protocol's
     * `HostMethod`) and `body` its message. Resolves to the host's answer, the
     * message of the same name in `HostResult`. */
    function requestHost(name, body, options) {
      const settle = result => {
        const answer = result.host;
        if (result.kind !== 'host' || !answer || answer.kind !== name) {
          throw runtimeFailure('ui_protocol_invalid', 'the request was answered in the shape of another method');
        }
        return answer[name] || {};
      };
      return openRequest({kind: 'host', host: {kind: name, [name]: body || {}}}, settle, options);
    }

    function openInOwnBrowser(target) {
      // A remote view is a person's own browser: the address bar is right
      // there, and the machine the runtime is on is not where they are.
      // With noopener the browser returns null even when the new tab opened.
      // A fulfilled request therefore acknowledges handoff, not tab visibility.
      try {
        window.open(target, '_blank', 'noopener,noreferrer');
        return Promise.resolve({opened: true, via: 'browser'});
      } catch (_failure) {
        return Promise.reject(runtimeFailure('ui_open_external_failed', 'the browser could not accept the link'));
      }
    }

    function stopKeepalive() {
      if (keepaliveTimer !== null) clearInterval(keepaliveTimer);
      keepaliveTimer = null;
    }

    /* Close for good. `failure` is what is still in flight fails with, and
     * its code is the reason the closed state reports. */
    const page = typeof document === 'undefined' ? null : document;
    function currentVisibility() {
      return typeof page?.visibilityState === 'string'
        ? (page.visibilityState === 'hidden' ? 'hidden' : 'visible') : null;
    }
    function changeValue(key, cleared, value) {
      if (stopped) throw runtimeFailure('ui_runtime_closed', 'the UI runtime is closed');
      if (typeof key !== 'string' || key === '') {
        throw runtimeFailure('ui_value_key_invalid', 'a value key must be a non-empty string');
      }
      const known = upValues.get(key);
      if (cleared && (!known || known.cleared)) return;
      const payload = cleared ? undefined : payloadOf(value);
      if (payload && payload.data.length > limits.max_participant_value_bytes) {
        throw runtimeFailure('ui_limit_exceeded', 'a value may be at most ' + limits.max_participant_value_bytes + ' bytes');
      }
      if (!cleared && (!known || known.cleared)) {
        let live = 0;
        for (const entry of upValues.values()) if (!entry.cleared) live += 1;
        if (live >= limits.max_participant_value_keys) {
          throw runtimeFailure('ui_limit_exceeded', 'a page may hold at most ' + limits.max_participant_value_keys + ' values');
        }
      }
      upValues.set(key, {version: ++valueVersion, payload, cleared});
      dirtyValues.add(key);
      scheduleValues();
    }

    function visibilityFrame() {
      const state = currentVisibility();
      return state === null ? null : {kind: 'visibility', visibility: {state}};
    }
    function reportVisibility() {
      const frame = visibilityFrame();
      if (!stopped && welcomed && frame) transmit([frame]);
    }

    function stopWith(failure) {
      page?.removeEventListener?.('visibilitychange', reportVisibility);
      stopped = true;
      welcomed = false;
      live = false;
      for (const timer of [reconnectTimer, watchTimer, valueTimer, ackTimer]) {
        if (timer !== null) clearTimeout(timer);
      }
      reconnectTimer = null;
      watchTimer = null;
      valueTimer = null;
      ackTimer = null;
      stopKeepalive();
      failPending(failure);
      for (const [, controller] of answering) controller.abort();
      answering.clear();
      if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
        document.removeEventListener('keydown', onInputActivity, true);
        document.removeEventListener('pointerdown', onInputActivity, true);
      }
      setConnectionState('closed', failure);
      if (socket && socket.readyState < 2) socket.close();
      closeBytes(failure);
    }

    function applyLimits(received) {
      if (!received) return;
      for (const name of Object.keys(limits)) {
        if (typeof received[name] === 'number' && received[name] > 0) limits[name] = received[name];
      }
    }

    function onWelcome(welcome) {
      applyLimits(welcome.limits);
      welcomed = true;
      reconnectDelayMs = 100;
      syncing = true;
      syncSeen = new Set();
      syncSeenWatched = new Set();
      if (welcome.restarted && welcomedBefore) startedOver();
      welcomedBefore = true;
      if (welcome.restarted && settings.onRestart) settings.onRestart();
      // What the runtime did not receive goes again, after everything it needs
      // to know this instance still holds.
      const first = [];
      for (const [key, entry] of upValues) first.push(valueFrame(key, entry));
      const visibility = visibilityFrame();
      if (visibility) first.push(visibility);
      first.push({kind: 'synced', synced: {}});
      dirtyValues.clear();
      writeBatch(first);
      const last = welcome.last_received || 0;
      acknowledged(last);
      for (const entry of upEntries) for (const piece of entry.pieces) writeBatch([piece]);
      if (helloWatch !== [...watchers.keys()].sort().join('\n')) scheduleWatch();
      else watchDirty = false;
      startKeepalive();
      welcomeMetadata = metadataOf(welcome.metadata);
      syncFocus = null;
    }

    let welcomeMetadata = null;
    let syncFocus = null;

    // The runtime replaces the complete list of individual host offers.
    let hostOffers = [];

    function setHosts(hosts) {
      hostOffers = hosts?.offers || [];
    }

    /* Focus values off the wire: each a JSON payload. */
    function focusOf(values) {
      const out = {};
      for (const [key, payload] of Object.entries(values || {})) out[key] = valueOf(payload);
      return out;
    }

    /* What the session says about itself, in the shape a page reads: every
     * field the session protocol's `SessionMetadata` has, with its default
     * where the wire left one out. */
    function metadataOf(metadata) {
      if (!metadata) return null;
      const out = {
        provider_slug: metadata.provider_slug || '',
        ui_kind_slug: metadata.ui_kind_slug || '',
        session_id: metadata.session_id || '',
        declaration: null,
      };
      const declared = metadata.declaration;
      if (declared) {
        const requires = declared.requires || {};
        out.declaration = {
          contract: declared.contract || '',
          requires: {version: requires.version || '', extensions: requires.extensions || {}},
          cardinality: declared.cardinality || 'multiple',
          default_panel: declared.default_panel || '',
          panels: (declared.panels || []).map(entry => ({
            id: entry.id || '',
            title: entry.title || '',
            reads_focus: entry.reads_focus || [],
            requests_focus: entry.requests_focus || [],
          })),
          schemas: declared.schemas || {},
        };
      }
      if (metadata.view) {
        out.view = {
          labels: metadata.view.labels || {},
          assets: Object.fromEntries(Object.entries(metadata.view.assets || {}).map(([name, reference]) => [name, {
            ref_id: reference.ref_id || '',
            media_type: reference.media_type || '',
            size_bytes: Number(reference.size_bytes || 0),
            url: reference.url || '',
          }])),
        };
      }
      if (metadata.context) out.context = metadata.context;
      return out;
    }

    function onSynced() {
      finishSync();
      live = true;
      const metadata = welcomeMetadata;
      const focus = syncFocus;
      welcomeMetadata = null;
      syncFocus = null;
      if (settings.onReady) settings.onReady(metadata);
      // An absent frame leaves focus unspecified. An empty map clears it.
      if (settings.onFocus && focus !== null) settings.onFocus(focus);
      setConnectionState('live');
    }

    function startKeepalive() {
      stopKeepalive();
      const interval = limits.keepalive_interval_ms;
      const timeout = limits.keepalive_timeout_ms;
      const period = Math.max(5, Math.min(1000, Math.floor(Math.min(interval, timeout) / 4)));
      lastReceived = Date.now();
      keepaliveTimer = setInterval(() => {
        const now = Date.now();
        if (now - lastReceived > timeout) {
          dropSocket(socket);
          return;
        }
        if (now - lastSent >= interval) transmit([{kind: 'ping', ping: {}}]);
        if (bytesSocket && bytesSocket.readyState === WebSocket.OPEN && now - bytesSent >= interval) {
          bytesSocket.send(wire.encodeBatch([{kind: 'ping', ping: {}}]));
          bytesSent = now;
        }
      }, period);
    }

    function receiveOrdered(frame) {
      const body = frame[frame.kind];
      if (frame.kind === 'message') {
        if (settings.onMessage) settings.onMessage(valueOf(body.payload));
      } else if (frame.kind === 'restart') {
        if (settings.onRestart) settings.onRestart();
      } else if (frame.kind === 'request') {
        // A page is never a host, so the Provider's are the requests it answers.
        if (body.kind === 'provider' && body.provider) handleRequest(body);
      } else if (frame.kind === 'request_cancel') {
        const controller = answering.get(body.request_id);
        if (controller) controller.abort();
      } else if (frame.kind === 'request_progress') {
        const waiting = pending.get(body.request_id);
        if (waiting && waiting.onProgress) waiting.onProgress(valueOf(body.payload));
      } else if (frame.kind === 'request_result') {
        const waiting = takePending(pending, body.request_id);
        if (!waiting) return;
        if (body.kind === 'error' || !body.kind) {
          waiting.reject(failure(body.error));
          return;
        }
        try {
          waiting.resolve(waiting.settle(body));
        } catch (error) {
          waiting.reject(error);
        }
      }
    }

    function onRejected(body) {
      if (body.sequence) upEntries = upEntries.filter(entry => entry.sequence !== body.sequence);
      if (settings.onRejected) settings.onRejected(failure(body.error));
    }

    /* The runtime opens with its welcome, or refuses with the closing frame.
     * A first frame of any other kind, or bytes that are no batch of frames,
     * come from a runtime of another session protocol: connecting again would
     * only meet it again. */
    function anotherProtocol() {
      return runtimeFailure('ui_protocol_unrecognized',
        'the runtime did not answer with a welcome of session protocol ' + protocol.version +
        '; it speaks a different session protocol');
    }

    function receiveFrame(frame) {
      lastReceived = Date.now();
      if (!welcomed && frame.kind !== 'welcome' && frame.kind !== 'closed') {
        stopWith(anotherProtocol());
        return;
      }
      switch (frame.kind) {
        case 'welcome': onWelcome(frame.welcome); return;
        case 'synced': onSynced(); return;
        case 'value': receiveValue(frame.value); return;
        case 'ack': {
          const last = frame.ack.sequence || 0;
          acknowledged(last);
          return;
        }
        case 'ping': transmit([{kind: 'pong', pong: {}}]); return;
        case 'rejected': onRejected(frame.rejected); return;
        case 'focus': {
          const focus = focusOf(frame.focus.values);
          if (syncing) syncFocus = focus;
          else if (settings.onFocus) settings.onFocus(focus);
          return;
        }
        case 'hosts':
          setHosts(frame.hosts);
          return;
        case 'bytes_wanted': ensureBytes().catch(() => {}); return;
        case 'closed': {
          const error = failure(frame.closed.error, 'ui_protocol_invalid', 'the connection was closed');
          // A missed keepalive only needs a new connection. Every other
          // reason is final: another page took this participant identity, the
          // session ended, or the connection was refused, and reconnecting
          // would only meet it again. A refusal carries its structured
          // `details` (with `ui_protocol_unsupported`, the contract the
          // runtime requires, the one offered and what is missing), so a page
          // can say what is lacking without reading words.
          if (error.code === 'ui_keepalive_timeout') dropSocket(socket);
          else stopWith(error);
          return;
        }
        default:
      }
      if (!frame.sequence) return;
      if (frame.sequence > downLast) {
        downLast = frame.sequence;
        const whole = assemble(frame);
        if (whole) receiveOrdered(whole);
      }
      scheduleAck();
    }

    function receive(event) {
      if (!event || typeof event.data === 'string') return;
      let frames;
      try {
        frames = wire.decodeBatch(new Uint8Array(event.data));
      } catch (_failure) {
        if (!welcomed) stopWith(anotherProtocol());
        else dropSocket(socket);
        return;
      }
      trace('<', frames);
      for (const frame of frames) {
        if (stopped) return;
        receiveFrame(frame);
      }
    }

    function dropSocket(target) {
      if (!target || target !== socket) return;
      if (target.readyState < 2) target.close();
      onClosed(target);
    }

    function onClosed(closed) {
      if (closed !== socket) return;
      socket = null;
      welcomed = false;
      live = false;
      syncing = false;
      stopKeepalive();
      // Stopped: `stopWith` already reported the closed state and its reason.
      reconnect();
    }

    function reconnect() {
      if (stopped || reconnectTimer !== null) return;
      setConnectionState('reconnecting');
      const delayMs = reconnectDelayMs;
      reconnectDelayMs = Math.min(reconnectDelayMs * 2, 5000);
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        open();
      }, delayMs);
    }

    function hello() {
      const keys = [...watchers.keys()].sort();
      helloWatch = keys.join('\n');
      const participant = {last_received: downLast, watch: keys, caller: settings.caller || 'person'};
      if (windowKey) participant.window_key = windowKey;
      if (settings.content !== undefined) participant.content = payloadOf(settings.content);
      const viewer = {participant, panel: panel() || '', locale: locale()};
      if (settings.implements !== undefined) viewer.implements = settings.implements;
      return {kind: 'hello', hello: {protocol, participant_id: participantId, instance_id: instanceId, kind: 'viewer', viewer}};
    }

    function open() {
      if (stopped) return;
      welcomed = false;
      let created;
      try {
        created = new WebSocket(socketUrl('__afui/runtime'));
        created.binaryType = 'arraybuffer';
      } catch (_failure) {
        reconnect();
        return;
      }
      socket = created;
      created.addEventListener('open', () => {
        if (socket !== created) return;
        writeBatch([hello()]);
      });
      created.addEventListener('message', event => {
        if (socket === created) receive(event);
      });
      created.addEventListener('close', () => onClosed(created));
      created.addEventListener('error', () => {});
    }

    /* The bytes connection: opened when something is read or when the runtime
     * asks, carrying reads in both directions. */
    let bytesSocket = null;
    let bytesOpening = null;
    let bytesSent = 0;
    const bytesReads = new Map(); // read id -> {resolve, reject, signal, abort}
    const offers = new Map(); // ref id -> {blob, revokeOnRelease}
    // The runtime's reads of this page's offers that are still being answered.
    const serving = new Map(); // read id -> {cancelled}

    function lostFailure() {
      return runtimeFailure('ui_bytes_connection_lost', 'the bytes connection ended before the read was answered');
    }

    function stopServing() {
      for (const [, read] of serving) read.cancelled = true;
      serving.clear();
    }

    function closeBytes(failure = lostFailure()) {
      const connection = bytesSocket;
      bytesSocket = null;
      bytesOpening = null;
      if (connection && connection.readyState < 2) connection.close();
      for (const [readId, waiting] of bytesReads) {
        finishRead(readId);
        waiting.reject(failure);
      }
      stopServing();
    }

    function sendBytes(frames) {
      return ensureBytes().then(connection => {
        connection.send(wire.encodeBatch(frames));
        bytesSent = Date.now();
      });
    }

    function ensureBytes() {
      if (stopped) return Promise.reject(runtimeFailure('ui_runtime_closed', 'the UI runtime is closed'));
      if (bytesSocket && bytesSocket.readyState === WebSocket.OPEN) return Promise.resolve(bytesSocket);
      if (bytesOpening) return bytesOpening;
      if (bytesSocket) closeBytes();
      let created;
      try {
        created = new WebSocket(socketUrl('__afui/runtime/bytes'));
        created.binaryType = 'arraybuffer';
      } catch (_failure) {
        return Promise.reject(lostFailure());
      }
      bytesSocket = created;
      bytesOpening = new Promise((resolve, reject) => {
        created.addEventListener('open', () => {
          if (bytesSocket !== created) return;
          bytesOpening = null;
          created.send(wire.encodeBatch([{kind: 'hello', hello: {
            protocol,
            participant_id: participantId,
            instance_id: instanceId,
            kind: 'bytes',
            bytes: {},
          }}]));
          bytesSent = Date.now();
          resolve(created);
        });
        created.addEventListener('message', event => {
          if (bytesSocket !== created || typeof event.data === 'string') return;
          let frames;
          try {
            frames = wire.decodeBatch(new Uint8Array(event.data));
          } catch (_failure) {
            created.close();
            return;
          }
          trace('<b', frames);
          for (const frame of frames) receiveBytesFrame(created, frame);
        });
        created.addEventListener('close', () => {
          if (bytesSocket === created) closeBytes();
          reject(lostFailure());
        });
        created.addEventListener('error', () => {});
      });
      return bytesOpening;
    }

    function finishRead(readId) {
      const waiting = bytesReads.get(readId);
      if (!waiting) return;
      bytesReads.delete(readId);
      waiting.signal?.removeEventListener('abort', waiting.abort);
      return waiting;
    }

    function receiveBytesFrame(connection, frame) {
      const body = frame[frame.kind];
      if (frame.kind === 'bytes_chunk') {
        const waiting = finishRead(body.read_id);
        if (!waiting) return;
        waiting.resolve({data: body.data || new Uint8Array(0), end: body.end === true});
      } else if (frame.kind === 'bytes_failed') {
        const waiting = finishRead(body.read_id);
        if (!waiting) return;
        waiting.reject(failure(body.error, 'ui_bytes_not_found', 'the read failed'));
      } else if (frame.kind === 'bytes_read') {
        answerRead(connection, body);
      } else if (frame.kind === 'bytes_read_cancel') {
        const read = serving.get(body.read_id);
        if (!read) return;
        read.cancelled = true;
        serving.delete(body.read_id);
      } else if (frame.kind === 'bytes_release') {
        const offer = offers.get(body.ref_id);
        if (offer && offer.revokeOnRelease) offers.delete(body.ref_id);
      } else if (frame.kind === 'ping') {
        connection.send(wire.encodeBatch([{kind: 'pong', pong: {}}]));
      } else if (frame.kind === 'closed') {
        connection.close();
      }
    }

    /* The runtime reads something this page offered: the requested part of
     * the blob, never more than one read may carry, and no more reads at once
     * than the limit allows. A read the runtime cancels answers nothing, even
     * when the blob finishes reading afterwards. */
    function answerRead(connection, body) {
      const send = frame => {
        if (connection.readyState === WebSocket.OPEN) connection.send(wire.encodeBatch([frame]));
      };
      const failed = (code, message) => send({kind: 'bytes_failed', bytes_failed: {read_id: body.read_id, error: runtimeError(code, message)}});
      if (serving.size >= limits.max_concurrent_reads || serving.has(body.read_id)) {
        failed('ui_reads_full', 'too many reads are in progress');
        return;
      }
      const offer = offers.get(body.ref_id);
      if (!offer) {
        failed('ui_bytes_not_found', 'the bytes are not offered or were revoked');
        return;
      }
      const blob = offer.blob;
      const offset = body.offset || 0;
      if (offset > blob.size) {
        failed('ui_bytes_range_invalid', 'the offset is past the end');
        return;
      }
      const length = Math.min(body.max_len || limits.max_read_bytes, limits.max_read_bytes);
      const stop = Math.min(offset + length, blob.size);
      const read = {cancelled: false};
      serving.set(body.read_id, read);
      const finish = frame => {
        if (read.cancelled) return;
        serving.delete(body.read_id);
        send(frame);
      };
      blob.slice(offset, stop).arrayBuffer().then(
        buffer => finish({kind: 'bytes_chunk', bytes_chunk: {
          read_id: body.read_id,
          data: new Uint8Array(buffer),
          end: stop >= blob.size,
        }}),
        () => finish({kind: 'bytes_failed', bytes_failed: {
          read_id: body.read_id,
          error: runtimeError('ui_bytes_not_found', 'the bytes could not be read'),
        }}),
      );
    }

    function bytesRefId(reference) {
      const id = reference && reference.ref_id;
      if (typeof id !== 'string' || id === '') {
        throw runtimeFailure('ui_bytes_reference_invalid', 'the AFUI bytes reference is invalid');
      }
      return id;
    }

    let readSequence = 0;

    function readChunk(reference, offset, maxLength, signal) {
      const refId = bytesRefId(reference);
      if (signal && signal.aborted) {
        return Promise.reject(runtimeFailure('ui_request_cancelled', 'the read was cancelled'));
      }
      readSequence += 1;
      const readId = 'x' + readSequence;
      const opening = ensureBytes();
      return new Promise((resolve, reject) => {
        let sentOn;
        const abort = () => {
          if (!finishRead(readId)) return;
          reject(runtimeFailure('ui_request_cancelled', 'the read was cancelled'));
          if (sentOn?.readyState === WebSocket.OPEN) {
            sentOn.send(wire.encodeBatch([{kind: 'bytes_read_cancel', bytes_read_cancel: {read_id: readId}}]));
            bytesSent = Date.now();
          }
        };
        bytesReads.set(readId, {resolve, reject, signal, abort});
        signal?.addEventListener('abort', abort, {once: true});
        opening.then(connection => {
          if (!bytesReads.has(readId)) return;
          if (connection.readyState !== WebSocket.OPEN) throw lostFailure();
          connection.send(wire.encodeBatch([{kind: 'bytes_read', bytes_read: {
            read_id: readId,
            ref_id: refId,
            offset,
            max_len: Math.min(maxLength, limits.max_read_bytes),
          }}]));
          sentOn = connection;
          bytesSent = Date.now();
        }).catch(error => {
          if (finishRead(readId)) reject(error);
        });
      });
    }

    /* Read from `offset` until `length` bytes are held or the source ends,
     * starting again from the position reached when the connection is lost. */
    async function readUpTo(reference, offset, length, signal) {
      const parts = [];
      let held = 0;
      let at = offset;
      let attempts = 0;
      while (length === undefined || held < length) {
        const want = length === undefined ? limits.max_read_bytes : length - held;
        let chunk;
        try {
          chunk = await readChunk(reference, at, want, signal);
        } catch (error) {
          attempts += 1;
          if (error.code === 'ui_bytes_connection_lost' && attempts < 3) continue;
          throw error;
        }
        attempts = 0;
        if (chunk.data.length > 0) {
          parts.push(chunk.data);
          held += chunk.data.length;
          at += chunk.data.length;
        }
        if (chunk.end) break;
        if (chunk.data.length === 0) {
          throw runtimeFailure('ui_bytes_source_gone', 'the source answered with nothing before its end');
        }
      }
      const out = new Uint8Array(held);
      let cursor = 0;
      for (const part of parts) {
        out.set(part, cursor);
        cursor += part.length;
      }
      return out;
    }

    const client = {
      get state() {
        return connectionState;
      },
      /* Say which keys this page is showing. The handler receives each
       * watched value the Provider publishes for the key, and the held one at
       * once if there is one; `undefined` means the key was cleared. Watched
       * values are their own namespace: a shared value of the same key goes
       * to `onValue` and never here, and a watched value never reaches
       * `onValue`. Returns a function that withdraws this
       * registration; calling it again does nothing. */
      watch(key, handler) {
        return watchKey(key, handler);
      },
      /* Publish a value, including null. Changes are coalesced locally.
       * Throws `ui_value_key_invalid` for an empty key, `ui_limit_exceeded`
       * past a limit, and `ui_runtime_closed` once closed. */
      setValue(key, value) {
        changeValue(key, false, value);
      },
      /* Remove a published key, with the same validation as setValue. */
      clearValue(key) {
        changeValue(key, true);
      },
      /* Tell the Provider something that need not be answered. Throws with
       * `code: 'ui_backlog_full'` and `retryable: true` while the runtime has
       * not yet acknowledged the earlier ones. */
      sendMessage(message) {
        if (stopped) throw runtimeFailure('ui_runtime_closed', 'the UI runtime is closed');
        sendOrdered({kind: 'message', message: {payload: payloadOf(message)}}, true);
      },
      /* Ask the Provider something and wait for the answer. `options` takes a
       * `signal` that withdraws the request and an `onProgress` callback. */
      request(payload, options) {
        let method;
        try {
          method = {kind: 'provider', provider: {payload: payloadOf(payload)}};
        } catch (error) {
          return Promise.reject(error);
        }
        const settle = result => {
          if (result.kind !== 'provider') {
            throw runtimeFailure('ui_protocol_invalid', 'the request was answered in the shape of another method');
          }
          return valueOf(result.provider && result.provider.payload);
        };
        return openRequest(method, settle, options);
      },
      /* Ask a host, with the same lifecycle as a request to the Provider:
       * `name` is a host method (`focus`, `open_external`, ...) and `body` its
       * message in the session protocol's field names. Resolves to the host's
       * answer; rejects with `ui_request_unsupported` when no host offers the
       * method, and takes a `signal` that withdraws it. `requestFocus` and
       * `openExternal` are this with their method's body. */
      requestHost(name, body, options) {
        return requestHost(name, body, options);
      },
      /* The host methods a request from this page may name now. */
      hostMethods() {
        return ['focus', 'open_external'].filter(method => hostOffers.some(offer => offer[method]));
      },
      /* A long sequence of which only a window is shown, kept in step with
       * its provider. `fetch(key, first, count, knownHashes, {signal})`
       * resolves to `{revision, count, rows: [{index, hash, value?}], next?}`;
       * a row without `value` means the hash did not change. The cache is a
       * bounded copy of remote rows, not application state. */
      rows(options) { return afuiWidgets.rows(options, watchKey); },
      /* The ways a request for these focus keys can be opened: always `default`,
       * then each of `new` and `background` offered
       * by a single host for every one of the keys. Read it when the gesture happens; it follows
       * the hosts as they connect and leave. */
      focusDispositions(keys) {
        const names = Array.isArray(keys) ? keys : [];
        const offered = ['new', 'background'].filter(value => names.length > 0
          && hostOffers.some(offer => names.every(key =>
            offer.focus?.dispositions?.[key]?.dispositions?.includes(value))));
        return ['default', ...offered];
      },
      /* Ask the host to take focus, opened as `options.disposition` (`default`,
       * `new` or `background`; omitted is `default`): `requestHost('focus', ...)`.
       * Resolves to `{accepted}`; rejects with a `code` when the values are
       * refused, no host answers focus, or the runtime started over first. A
       * disposition no host offers for every key is answered as
       * `default`. */
      requestFocus(values, options) {
        const focusOptions = options || {};
        let body;
        try {
          body = {
            panel: focusOptions.panel || panel() || '',
            values: Object.fromEntries(Object.entries(values || {}).map(([key, value]) => [key, jsonPayload(value)])),
            disposition: focusOptions.disposition === 'new' || focusOptions.disposition === 'background'
              ? focusOptions.disposition : undefined,
          };
        } catch (_failure) {
          return Promise.reject(runtimeFailure('ui_action_encode_failed', 'the focus values could not be encoded as JSON'));
        }
        return requestHost('focus', body, {signal: focusOptions.signal})
          .then(answer => ({accepted: answer.accepted === true}));
      },
      /* Open a URL outside the page.
       *
       * A page never navigates its own surface to a remote site: a window
       * has no address bar, so the person could not see where they were. When
       * a host answers `open_external` (AFUI itself does, for the local window
       * it opened, handing the URL to the system default browser), the page
       * asks it: `requestHost('open_external', {url})`. Otherwise the page is
       * in a browser of the person's own and opens a new tab right there. Only
       * plain http/https URLs are eligible, and the host checks that again.
       * Resolves to `{opened, via}` when the opening request is handed off;
       * the page's own browser cannot confirm tab visibility while preserving
       * noopener. Rejects with a `code` when the URL was refused, the host
       * could not start a browser, or the runtime started over first; takes a
       * `signal` that withdraws the request. */
      openExternal(target, options) {
        const value = typeof target === 'string' ? target.trim() : '';
        if (!/^https?:\/\/[^\s/]/i.test(value)) {
          return Promise.reject(runtimeFailure('ui_open_external_url_invalid', 'only a plain http or https URL can be opened outside the page'));
        }
        if (stopped) return Promise.reject(runtimeFailure('ui_runtime_closed', 'the UI runtime is closed'));
        // Who opens it is only known once the runtime has said what the hosts answer.
        if (!welcomedBefore) return Promise.reject(runtimeFailure('ui_runtime_closed', 'the UI runtime is not connected yet'));
        if (!hostOffers.some(offer => offer.open_external)) return openInOwnBrowser(value);
        return requestHost('open_external', {url: value}, options)
          .then(() => ({opened: true, via: 'host'}));
      },
      /* The address an element can load a reference from. */
      bytesUrl(reference) {
        const path = reference && reference.url;
        if (typeof path !== 'string' || !/^__afui\/bytes\/[0-9A-Za-z_-]+$/.test(path)) {
          throw runtimeFailure('ui_bytes_reference_invalid', 'the AFUI bytes reference has no address');
        }
        return url(path);
      },
      /* All the bytes of a reference, as a `Uint8Array`. */
      read(reference, options) {
        return readUpTo(reference, 0, undefined, options && options.signal);
      },
      /* Up to `length` bytes from `offset`; fewer when the source ends first. */
      readRange(reference, offset, length, options) {
        if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isSafeInteger(length) || length < 0) {
          return Promise.reject(runtimeFailure('ui_bytes_range_invalid', 'the range must be non-negative integers'));
        }
        return readUpTo(reference, offset, length, options && options.signal);
      },
      /* Tell the runtime this page no longer needs a reference it was given.
       * Returns nothing; once closed it does nothing. */
      release(reference) {
        if (stopped) return;
        const id = bytesRefId(reference);
        sendBytes([{kind: 'bytes_release', bytes_release: {ref_id: id}}]).catch(() => {});
      },
      /* Offer bytes the Provider may read. Accepts a `Blob`, a `File` or a
       * `Uint8Array`; the bytes stay in this page until `revoke()`, or until
       * the Provider releases the reference when `options.revokeOnRelease`
       * is set. `options.mediaType` defaults to the blob's own type. */
      offerBytes(source, options) {
        const mediaType = options ? options.mediaType : undefined;
        const blob = isBytes(source) ? new Blob([source]) : source;
        if (!blob || typeof blob.slice !== 'function' || typeof blob.size !== 'number') {
          throw new TypeError('offerBytes needs a Blob, a File or a Uint8Array');
        }
        const id = randomId('b');
        offers.set(id, {blob, revokeOnRelease: options ? options.revokeOnRelease === true : false});
        const ref = {
          ref_id: id,
          media_type: mediaType || blob.type || 'application/octet-stream',
          size_bytes: blob.size,
        };
        return {ref, revoke() { offers.delete(id); }};
      },
      close() {
        if (stopped) return;
        stopWith(runtimeFailure('ui_runtime_closed', 'the UI runtime was closed locally'));
      },
    };
    page?.addEventListener?.('visibilitychange', reportVisibility);
    open();
    return client;
  }

  /* Saving an edit while a person is still making it.
   *
   * Transport only. The debounce, one save on the wire at a time, the
   * `base_hash` written back so the next save is against what the server
   * actually holds, and the separate `onConflict` for a 409 — all of that is
   * the same everywhere. What a conflict *looks like* is the Provider's: this
   * says one happened and hands back what the server has.
   *
   * One at a time because every save names the hash it was made against. A
   * second save sent while the first is still in flight names the hash from
   * before the first, and the server — which has just moved past it — answers
   * a conflict that never happened. So a newer value waits, replacing any
   * value already waiting, and goes out with the hash the reply returned.
   *
   * `save` must resolve to the new base hash, or reject. */
  function autosave(options) {
    const settings = options || {};
    const delay = settings.delayMs || 600;
    let timer = null;
    let baseHash = settings.baseHash || '';
    /* Whether a save is on the wire. */
    let inFlight = false;
    /* The newest value waiting for the save in flight, and everyone waiting
     * for it to land. */
    let queued = null;

    function run(value) {
      if (inFlight) {
        const waiters = queued ? queued.waiters : [];
        queued = {value, waiters};
        return new Promise(resolve => waiters.push(resolve));
      }
      /* Marked before `send` runs, not with the promise it returns: a `save`
       * that throws before returning a promise runs the `finally` below
       * before `send` returns, and an assignment after it would leave a
       * settled save marked as on the wire for good. */
      inFlight = true;
      return send(value);
    }

    async function send(value) {
      try {
        const next = await settings.save(value, baseHash);
        if (typeof next === 'string') baseHash = next;
        /* A newer value is about to go out; this one is not the state to
         * report. */
        if (!queued && settings.onSaved) settings.onSaved(baseHash);
      } catch (failure) {
        if (failure && failure.status === 409 && settings.onConflict) {
          /* What is waiting was typed against the copy that just lost; the
           * Provider decides what happens to it. */
          const dropped = queued;
          queued = null;
          if (dropped) dropped.waiters.forEach(resolve => resolve());
          settings.onConflict(failure);
        } else if (!queued && settings.onError) {
          settings.onError(failure);
        }
      } finally {
        inFlight = false;
        const waiting = queued;
        queued = null;
        if (waiting) {
          const landed = () => waiting.waiters.forEach(resolve => resolve());
          run(waiting.value).then(landed, landed);
        }
      }
    }

    return {
      get baseHash() {
        return baseHash;
      },
      /* Call on every keystroke; the debounce is here so the caller's handler
       * stays one line. */
      changed(value) {
        if (timer !== null) clearTimeout(timer);
        timer = setTimeout(() => {
          timer = null;
          run(value);
        }, delay);
      },
      /* Save now — on blur, or before something that must not lose the edit. */
      flush(value) {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        return run(value);
      },
      /* Anything not yet saved: waiting on the debounce, on the wire, or
       * queued behind the save on the wire. */
      pending() {
        return timer !== null || inFlight || queued !== null;
      },
    };
  }

  /* Warn before leaving with an unsaved edit.
   *
   * The browser decides the wording; all a page can do is say whether there is
   * something to lose. `isDirty` is asked at the moment of leaving rather than
   * tracked here, so a page that saved in between does not warn about nothing. */
  function guardUnload(isDirty) {
    window.addEventListener('beforeunload', event => {
      if (!isDirty()) return;
      event.preventDefault();
      event.returnValue = '';
    });
  }

  /* Poll only while somebody is looking.
   *
   * A background tab polling a session is traffic for nobody, and on a laptop
   * it is battery for nobody. Running once immediately on becoming visible is
   * the point: what a person sees when they come back should be current, not
   * one interval stale.
   *
   * The caller's `stop` and the pause a hidden tab causes are deliberately not
   * the same thing. Sharing one of them reads as an economy right up until a
   * page that stopped polling — because it navigated away from the view that
   * wanted it — starts again by itself the next time somebody switches tabs
   * back, and runs immediately on arrival while doing it. Stopping is final. */
  function whileVisible(run, intervalMs) {
    let timer = null;
    let stopped = false;
    function pause() {
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
    }
    function start() {
      if (stopped || timer !== null) return;
      run();
      timer = setInterval(run, intervalMs);
    }
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') start();
      else pause();
    });
    if (document.visibilityState !== 'hidden') start();
    return {
      stop() {
        stopped = true;
        pause();
      },
    };
  }

  /* End this session from inside its own page. Whoever created it sees the
   * same ending as a closed window. */
  async function end() {
    const response = await fetch(url('__afui/end'), {method: 'POST', cache: 'no-store'});
    if (!response.ok) {
      throw runtimeFailure('ui_session_end_failed', 'the UI session could not be ended', {status: response.status});
    }
  }


  /* Called by the embedding host in this page's isolated origin with the CSS
   * projection of its resolved theme: an object of custom property names to
   * values. A call replaces the whole host theme: a known name the call does
   * not carry is removed, so the page falls back to its baseline for it.
   * Values stay CSS property values rather than becoming a stylesheet or
   * markup. A name of the right form that this runtime does not know is from
   * a newer theme and is ignored. */
  // BEGIN GENERATED theme-names: scripts/test.sh generate
  const themeTokens = new Set([
    '--afui-accent',
    '--afui-accent-bg',
    '--afui-accent-fill',
    '--afui-accent-fill-strong',
    '--afui-accent-ink',
    '--afui-danger',
    '--afui-danger-bg',
    '--afui-danger-ink',
    '--afui-fill',
    '--afui-fill-strong',
    '--afui-focus',
    '--afui-info',
    '--afui-info-bg',
    '--afui-info-ink',
    '--afui-ink',
    '--afui-line',
    '--afui-line-strong',
    '--afui-muted',
    '--afui-ok',
    '--afui-ok-bg',
    '--afui-ok-ink',
    '--afui-on-accent',
    '--afui-on-danger',
    '--afui-on-info',
    '--afui-on-ok',
    '--afui-on-warn',
    '--afui-page',
    '--afui-panel',
    '--afui-panel-strong',
    '--afui-warn',
    '--afui-warn-bg',
    '--afui-warn-ink',
    '--afui-font-ui',
    '--afui-font-mono',
    '--afui-text-scale',
    '--afui-text-title-size',
    '--afui-text-title-weight',
    '--afui-text-title-line-height',
    '--afui-text-title2-size',
    '--afui-text-title2-weight',
    '--afui-text-title2-line-height',
    '--afui-text-title3-size',
    '--afui-text-title3-weight',
    '--afui-text-title3-line-height',
    '--afui-text-headline-size',
    '--afui-text-headline-weight',
    '--afui-text-headline-line-height',
    '--afui-text-body-size',
    '--afui-text-body-weight',
    '--afui-text-body-line-height',
    '--afui-text-callout-size',
    '--afui-text-callout-weight',
    '--afui-text-callout-line-height',
    '--afui-text-caption-size',
    '--afui-text-caption-weight',
    '--afui-text-caption-line-height',
    '--afui-text-label-size',
    '--afui-text-label-weight',
    '--afui-text-label-line-height',
    '--afui-text-mono-size',
    '--afui-text-mono-weight',
    '--afui-text-mono-line-height',
    '--afui-space-page',
    '--afui-space-segment',
    '--afui-space-section',
    '--afui-space-field',
    '--afui-space-grid',
    '--afui-space-row',
    '--afui-space-inline',
    '--afui-space-stack',
    '--afui-space-label',
    '--afui-space-inset',
    '--afui-space-page-max-width',
    '--afui-radius-control',
    '--afui-radius-field',
    '--afui-radius-tile',
    '--afui-radius-group',
    '--afui-radius-icon',
    '--afui-shape-control',
    '--afui-border-width',
    '--afui-border-strong-width',
    '--afui-focus-width',
    '--afui-focus-offset',
    '--afui-elevation-1-y',
    '--afui-elevation-1-blur',
    '--afui-elevation-1-opacity',
    '--afui-elevation-2-y',
    '--afui-elevation-2-blur',
    '--afui-elevation-2-opacity',
    '--afui-control-small-height',
    '--afui-control-small-padding-x',
    '--afui-control-small-min-width',
    '--afui-control-small-icon',
    '--afui-control-small-text',
    '--afui-control-regular-height',
    '--afui-control-regular-padding-x',
    '--afui-control-regular-min-width',
    '--afui-control-regular-icon',
    '--afui-control-regular-text',
    '--afui-control-large-height',
    '--afui-control-large-padding-x',
    '--afui-control-large-min-width',
    '--afui-control-large-icon',
    '--afui-control-large-text',
    '--afui-control-number-width',
    '--afui-control-disabled-opacity',
    '--afui-control-menu-min-width',
    '--afui-control-menu-max-width',
    '--afui-collection-row-min-height',
    '--afui-collection-media-column',
    '--afui-collection-rail',
    '--afui-collection-avatar',
    '--afui-collection-media-min-height',
    '--afui-collection-media-max-height',
    '--afui-collection-trailing-max-width',
    '--afui-collection-cell-max-width',
    '--afui-collection-bar-height',
    '--afui-collection-bar-threshold',
    '--afui-collection-narrow-threshold',
    '--afui-form-label-min-width',
    '--afui-form-label-max-width',
    '--afui-form-label-width',
    '--afui-form-wide-threshold',
    '--afui-form-dialog-width',
  ]);
  // END GENERATED theme-names
  const themeTokenPattern = /^--afui-[a-z0-9-]+$/;

  function setTheme(tokens) {
    if (!tokens || typeof tokens !== 'object' || Array.isArray(tokens)) {
      throw new TypeError('theme tokens must be an object');
    }
    const entries = Object.entries(tokens);
    for (const [name, value] of entries) {
      if (!themeTokenPattern.test(name) || typeof value !== 'string') {
        throw new TypeError('invalid AFUI theme token: ' + name);
      }
    }
    const style = document.documentElement.style;
    const given = new Map(entries.filter(([name]) => themeTokens.has(name)));
    for (const name of themeTokens) {
      if (given.has(name)) style.setProperty(name, given.get(name));
      else style.removeProperty(name);
    }
  }

  return {
    setTheme,
    themeVersion: 4,
    panel,
    locale,
    sessionRoot,
    url,
    status,
    connection,
    inFlight,
    decide,
    connect,
    runtimeError,
    frame,
    place,
    list,
    autosave,
    guardUnload,
    whileVisible,
    end,
  };
})();
