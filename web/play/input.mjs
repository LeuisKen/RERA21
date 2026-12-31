import { createLock } from './lock.mjs';

const modifierFlags = event => Number(event.shiftKey) | (event.ctrlKey << 1) | (event.altKey << 2);

// Pointer Lock supplies movement deltas, but button events still carry the
// stationary OS position. Never feed that position to the game under lock.
export function mousePacket(canvas, action, event, relative) {
  const rect = canvas.getBoundingClientRect();
  const moving = action === 'move';
  const x = relative ? (moving ? event.movementX : 0) : event.clientX - rect.left;
  const y = relative ? (moving ? event.movementY : 0) : event.clientY - rect.top;
  const flags = modifierFlags(event);
  return [action, x * canvas.width / rect.width, y * canvas.height / rect.height, relative, flags];
}

export function attachInput(canvas, button, send) {
  let held = null, active = !document.hidden, unlocking = false;
  const stop = new AbortController();
  const options = { signal: stop.signal };
  const leave = () => {
    held = null;
    canvas.classList.remove('playing');
    send({ leave: true });
  };
  const unlock = () => {
    if (!active || unlocking) return;
    unlocking = true;
    lock.sync(false);
    send({ unlock: true });
  };
  const lock = createLock(canvas, {
    onUnlock: unlock,
    onChange(locked) {
      if (!locked) leave();
      updateButton(locked);
    }
  });
  button.disabled = typeof canvas.requestPointerLock !== 'function';
  let enabled = !button.disabled;
  try { enabled &&= localStorage.getItem('rera21.pointerLock') !== 'off'; } catch {}
  function updateButton(locked) {
    button.textContent = locked ? '已锁定 · Esc' : enabled ? '锁定鼠标' : '自由鼠标';
  }
  function apply() {
    updateButton(lock.locked && enabled);
    lock.enable(enabled);
    button.setAttribute('aria-pressed', String(enabled));
  }
  apply();
  button.onclick = () => {
    enabled = !enabled;
    try { localStorage.setItem('rera21.pointerLock', enabled ? 'on' : 'off'); } catch {}
    apply();
    canvas.focus();
  };

  const pointer = (action, e) => {
    if (active && !unlocking) send({ pointer: mousePacket(canvas, action, e, lock.locked) });
  };
  canvas.addEventListener('pointerdown', e => {
    if (unlocking || held !== null || !e.isPrimary || ![0, 2].includes(e.button)) return;
    if (!active && !document.hidden && document.hasFocus()) focus(true);
    if (!active) return;
    e.preventDefault();
    canvas.focus({ preventScroll: true });
    held = { id: e.pointerId, button: e.button };
    // Keep this on the input stack. A worker reply would lose activation.
    pointer(held.button === 2 ? 'rightdown' : 'down', e);
    if (!lock.locked) {
      canvas.setPointerCapture(e.pointerId);
      lock.gesture(e);
    }
  }, options);
  function endPress(e) {
    if (!e.isPrimary || held?.id !== e.pointerId) return;
    pointer(held.button === 2 ? 'rightup' : 'up', e);
    held = null;
  }
  canvas.addEventListener('pointermove', e => {
    if (!e.isPrimary || (held && held.id !== e.pointerId)) return;
    // For a chorded mouse the first button release arrives as pointermove.
    // The game tracks only the button that started the current gesture.
    if (held && e.pointerType === 'mouse' && e.buttons && e.button === held.button
        && !(e.buttons & (held.button === 2 ? 2 : 1))) endPress(e);
    if (!lock.locked) pointer('move', e);
  }, options);
  // Safari and Chromium both deliver the relative stream as mousemove.
  canvas.addEventListener('mousemove', e => {
    if (lock.locked) pointer('move', e);
  }, options);
  canvas.addEventListener('pointerup', endPress, options);
  canvas.addEventListener('pointercancel', e => { if (held?.id === e.pointerId) leave(); }, options);
  canvas.addEventListener('pointerleave', e => {
    if (!e.isPrimary) return;
    if (!lock.locked && document.pointerLockElement !== canvas && held === null) leave();
  }, options);
  canvas.addEventListener('contextmenu', e => e.preventDefault(), options);
  canvas.addEventListener('wheel', e => {
    e.preventDefault();
    if (!active || unlocking) return;
    send({ wheel: [-e.deltaY / (e.deltaMode === 1 ? 1 : 75), e.ctrlKey || e.metaKey] });
  }, { ...options, passive: false });

  function key(e) {
    if (!active || e.isComposing) return;
    const down = e.type === 'keydown';
    if (down && e.metaKey) return;
    if (down && e.ctrlKey && e.code === 'KeyV') return; // Let the paste event supply the text.
    if (!e.metaKey) e.preventDefault();
    if (/^(Control|Shift|Alt)(Left|Right)$/.test(e.code)) {
      send({ modifiers: modifierFlags(e) });
    }
    if (e.repeat) return;
    if (e.code === 'Escape' && (lock.locked || unlocking)) {
      if (down) unlock();
      return;
    }
    const modifiers = (e.ctrlKey ? 'Ctrl+' : '') + (e.shiftKey ? 'Shift+' : '') + (e.altKey ? 'Alt+' : '');
    send({ key: [modifiers + e.code, down] });
    if (down && e.key.length === 1 && !e.ctrlKey && !e.altKey) send({ text: e.key });
  }
  canvas.addEventListener('blur', () => {
    if (!active) return;
    lock.blur();
    held = null;
    canvas.classList.remove('playing');
    send({ reset: true });
  }, options);
  canvas.addEventListener('paste', e => {
    if (!active) return;
    e.preventDefault();
    const text = e.clipboardData?.getData('text/plain');
    if (text) send({ text });
  }, options);
  canvas.addEventListener('keydown', key, options);
  canvas.addEventListener('keyup', key, options);
  function focus(next) {
    if (active === next) return;
    active = next;
    if (!active) {
      lock.sync(false);
      lock.blur();
      held = null;
      unlocking = false;
      canvas.classList.remove('playing');
    }
    send({ focus: active });
  }
  window.addEventListener('blur', () => focus(false), options);
  window.addEventListener('focus', () => focus(!document.hidden), options);
  document.addEventListener('visibilitychange', () => focus(!document.hidden && document.hasFocus()), options);
  return {
    sync({ eligible, painted, unlockHandled }) {
      // Cancelling a placement can leave the battlefield running. Wait for
      // the worker to consume Escape, never for a fixed number of frames.
      if (unlockHandled || !eligible) unlocking = false;
      lock.sync(active && !unlocking && eligible);
      canvas.classList.toggle('playing', active && painted);
    },
    dispose() {
      stop.abort();
      lock.dispose();
      button.onclick = null;
      canvas.classList.remove('playing');
    }
  };
}
