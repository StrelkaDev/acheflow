// One-shot startup screen. No credentials, network requests or telemetry.
(() => {
  const screen = document.getElementById('acheflow-startup');
  if (!screen) return;
  const title = document.getElementById('acheflow-startup-title');
  const detail = document.getElementById('acheflow-startup-detail');
  const retry = document.getElementById('acheflow-startup-retry');
  let preference;
  try {
    preference = JSON.parse(window.localStorage.getItem('acheflow.workspaces.v1'))?.preferences?.language;
  } catch {
    // The catalog may be unavailable, or a previous session may have saved invalid data.
  }
  const supported = (tag) => {
    const language = tag?.trim().toLowerCase().split(/[-_.@]/)[0];
    return language === 'ru' || language === 'en' ? language : undefined;
  };
  const language = preference === 'en' || preference === 'ru'
    ? preference
    : [...(navigator.languages ?? []), navigator.language].map(supported).find(Boolean) ?? 'en';
  document.documentElement.lang = language;
  const ru = language === 'ru';
  const copy = {
    loading: ru ? 'Загрузка студии' : 'Loading your studio',
    downloading: ru ? 'Первый запуск может занять больше времени из-за загрузки Acheflow.' : 'The first visit may take a little longer while Acheflow downloads.',
    preparing: ru ? 'Подготовка студии' : 'Preparing your studio',
    initializing: ru ? 'Запуск интерфейса и графики…' : 'Initializing the interface and graphics…',
    failure: ru ? 'Не удалось запустить Acheflow' : 'Acheflow could not start',
    retry: ru ? 'Перезагрузите страницу. Если ошибка повторится, проверьте соединение и поддержку WebGPU.' : 'Reload the page to try again. If this continues, check your connection and browser support for WebGPU.',
    incompatible: ru ? 'Acheflow не запускается в этом браузере' : 'Acheflow cannot start in this browser',
    requirements: ru ? 'Откройте Acheflow по доверенному HTTPS в браузере с поддержкой WebGPU.' : 'Open Acheflow over trusted HTTPS in a browser with WebGPU support.',
    slow: ru ? 'Загрузка идёт дольше обычного. Оставьте страницу открытой или проверьте соединение и перезагрузите её.' : 'This is taking longer than usual. Keep this page open, or check your connection and reload.',
    stopped: ru ? 'Запуск графики прерван. Перезагрузите страницу, чтобы повторить попытку.' : 'Graphics initialization stopped. Reload the page to try again.',
    graphics: ru ? 'Браузер не смог запустить графический интерфейс. Обновите браузер и перезагрузите страницу.' : 'This browser could not initialize the graphics interface. Update the browser and reload.',
  };
  retry.textContent = ru ? 'Перезагрузить' : 'Reload';
  if (ru) document.title = 'Acheflow · Студия';
  const restore = [];
  let finished = false;
  let submitted = false;
  let slowTimer;
  const contexts = new WeakMap();
  const frameQueues = new WeakSet();
  const cleanup = () => {
    clearTimeout(slowTimer);
    for (const undo of restore.reverse()) undo();
    window.removeEventListener('error', onError, true);
    window.removeEventListener('unhandledrejection', onError);
    window.removeEventListener('TrunkApplicationStarted', preparing);
  };
  const fail = (heading, message) => {
    if (finished) return;
    finished = true;
    cleanup();
    screen.setAttribute('aria-busy', 'false');
    screen.setAttribute('data-error', 'true');
    title.textContent = heading;
    detail.textContent = message;
    retry.hidden = false;
  };
  const onError = event => {
    // Missing optional images do not prevent startup. Runtime/module failures do.
    if (event.target && event.target !== window && event.target.tagName !== 'SCRIPT') return;
    fail(copy.failure, copy.retry);
  };
  const preparing = () => {
    if (finished) return;
    title.textContent = copy.preparing;
    detail.textContent = copy.initializing;
  };
  const ready = () => {
    if (finished) return;
    finished = true;
    cleanup();
    screen.remove();
  };
  const wrap = (prototype, name, replacement) => {
    const original = Object.getOwnPropertyDescriptor(prototype, name);
    if (!original || typeof original.value !== 'function') throw new Error('Unsupported graphics API');
    const wrapped = replacement(original.value);
    Object.defineProperty(prototype, name, {...original, value: wrapped});
    restore.push(() => {
      if (prototype[name] === wrapped) Object.defineProperty(prototype, name, original);
    });
  };
  retry.addEventListener('click', () => location.reload());
  window.addEventListener('error', onError, true);
  window.addEventListener('unhandledrejection', onError);
  window.addEventListener('TrunkApplicationStarted', preparing);
  title.textContent = copy.loading;
  detail.textContent = copy.downloading;
  if (!isSecureContext || !navigator.gpu) {
    fail(copy.incompatible, copy.requirements);
    return;
  }
  slowTimer = setTimeout(() => {
    if (finished) return;
    detail.textContent = copy.slow;
    retry.hidden = false;
  }, 30000);
  try {
    // Canvas insertion precedes asynchronous wgpu initialization. Wait for actual
    // work on its configured queue, not an arbitrary delay or a canvas element.
    wrap(GPUCanvasContext.prototype, 'configure', original => function(options) {
      const result = Reflect.apply(original, this, [options]);
      if (this.canvas?.nodeName === 'CANVAS' && this.canvas.isConnected) {
        contexts.set(this, options.device.queue);
        preparing();
      }
      return result;
    });
    wrap(GPUCanvasContext.prototype, 'getCurrentTexture', original => function(...args) {
      const texture = Reflect.apply(original, this, args);
      const queue = contexts.get(this);
      if (queue) frameQueues.add(queue);
      return texture;
    });
    wrap(GPUQueue.prototype, 'submit', original => function(...args) {
      const result = Reflect.apply(original, this, args);
      if (!submitted && frameQueues.has(this)) {
        submitted = true;
        this.onSubmittedWorkDone().then(
          () => requestAnimationFrame(() => requestAnimationFrame(ready)),
          () => fail(copy.failure, copy.stopped)
        );
      }
      return result;
    });
  } catch {
    fail(copy.failure, copy.graphics);
  }
})();
