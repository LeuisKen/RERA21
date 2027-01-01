import { attachInput, readControls, saveControls } from './input.mjs';

const $ = selector => document.querySelector(selector);
let canvas = $('canvas');
const form = $('form'), status = $('output'), mountError = $('#mount-error');
const params = new URLSearchParams(location.search);
const profile = params.get('game') === 'yuri' ? 'yuri' : 'ra2';
const direct = params.get('start') === 'battle';

function link(id, mode, battle, selected) {
  const url = new URL(location.href);
  url.searchParams.set('game', mode);
  url.searchParams.set('start', battle ? 'battle' : 'menu');
  const a = $('#' + id);
  a.href = url;
  if (selected) a.setAttribute('aria-current', 'page');
}

link('ra2', 'ra2', direct, profile === 'ra2');
link('yuri', 'yuri', direct, profile === 'yuri');
link('menu', profile, false, !direct);
link('battle', profile, true, direct);

let audio, nextSample = 0, enabled = false;
function play(pcm, rate) {
  if (!enabled || audio.state !== 'running' || document.hidden) return;
  const count = pcm.length / 2;
  const buffer = audio.createBuffer(2, count, rate);
  const l = buffer.getChannelData(0), r = buffer.getChannelData(1);
  for (let i = 0; i < count; i++) {
    l[i] = pcm[i * 2];
    r[i] = pcm[i * 2 + 1];
  }
  const source = audio.createBufferSource();
  source.buffer = buffer;
  source.connect(audio.destination);
  if (nextSample < audio.currentTime || nextSample > audio.currentTime + 0.4) {
    nextSample = audio.currentTime + 0.065;
  }
  source.start(nextSample);
  nextSample += buffer.duration;
}

const main = $('main');
const website = $('#website');
$('#website button').onclick = () => website.close();
website.onclose = () => canvas.focus();
const fullscreen = main.requestFullscreen || main.webkitRequestFullscreen;
$('#full').disabled = !fullscreen;
$('#full').onclick = () => {
  fullscreen.call(main);
  canvas.focus();
};

function start(files, font) {
  mountError.hidden = true;
  form.hidden = true;
  status.hidden = false;
  status.textContent = '正在加载游戏…';
  const worker = new Worker('./engine.mjs', { type: 'module' });
  const surface = canvas.transferControlToOffscreen?.();
  const context = surface ? null : canvas.getContext('2d', { alpha: false });
  let live = false, active = !document.hidden, busy = false, stopped = false;
  function send(m) {
    if (m.focus !== undefined) active = m.focus;
    worker.postMessage(m);
    if (m.focus) paint();
  }
  const input = attachInput(canvas, $('#lock'), send);
  function stop(message) {
    if (stopped) return;
    stopped = true;
    live = false;
    input.dispose();
    worker.terminate();
    if (audio) audio.close();
    audio = null;
    enabled = false;
    nextSample = 0;
    $('#audio').disabled = true;
    $('#audio').textContent = '开启声音';
    $('#audio').setAttribute('aria-pressed', 'false');
    if (files) {
      // A transferred canvas cannot be transferred again. Keep the file
      // inputs intact so an incomplete selection can be corrected in place.
      const fresh = canvas.cloneNode(false);
      canvas.replaceWith(fresh);
      canvas = fresh;
      status.hidden = true;
      mountError.textContent = message;
      mountError.hidden = false;
      form.hidden = false;
      return;
    }
    status.textContent = message;
    status.hidden = false;
  }
  function paint() {
    if (!live || !active || busy) return;
    busy = true;
    send({ frame: true });
  }
  $('#audio').disabled = false;
  $('#audio').onclick = async () => {
    audio ??= new AudioContext();
    if (enabled) await audio.suspend();
    else await audio.resume();
    enabled = audio.state === 'running';
    send({ sound: enabled });
    $('#audio').textContent = enabled ? '关闭声音' : '开启声音';
    $('#audio').setAttribute('aria-pressed', String(enabled));
    canvas.focus();
  };
  worker.onerror = e => stop(e.message || '无法启动游戏线程');
  worker.onmessage = ({ data: m }) => {
    if (m.error) return stop(m.error);
    if (m.visitWebsite && live && active && !stopped) {
      const tab = window.open('about:blank', '_blank');
      if (tab) {
        tab.opener = null;
        tab.location.replace('https://rera21.org/');
      } else {
        // Worker events may arrive after the browser's user activation expires.
        website.showModal();
      }
      return;
    }
    if (m.controls !== undefined) saveControls(m.controls);
    if (m.ready) {
      document.title = [m.label, $('#' + profile).textContent, 'Web'].join(' · ');
      $('small').textContent = m.label.replace(/^RERA21 /, '') || 'Web';
      if (!surface) {
        canvas.width = m.width;
        canvas.height = m.height;
      }
      live = true;
      busy = true; // The worker always sends its first frame after ready.
      if (!active) send({ focus: false });
    }
    if (m.pcm) play(m.pcm, m.rate);
    if (m.frame) {
      if (m.pixels) context.putImageData(new ImageData(m.pixels, canvas.width, canvas.height), 0, 0);
      if (m.quit) return stop('游戏已退出。点击上方主菜单或快速开局重新进入。');
      if (!status.hidden) {
        status.hidden = true;
        if (active) canvas.focus({ preventScroll: true });
      }
      input.sync(m);
      busy = false;
      requestAnimationFrame(paint);
    }
  };
  worker.postMessage({
    boot: true, files, font, surface, profile, direct, controls: readControls()
  }, surface ? [surface] : []);
}

form.onsubmit = e => {
  e.preventDefault();
  start([...$('#files').files], $('#font').files[0]);
};
if (form.hidden) start();
