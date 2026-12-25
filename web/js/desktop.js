// Tauri 2 桌面端能力桥接：普通浏览器（pada web）环境下零依赖安全回退，桌面端自动启用原生对话框、拖放与外链打开。

function tauriCore() {
  if (typeof window === 'undefined') return null;
  if (window.__TAURI__?.core?.invoke) return window.__TAURI__.core;
  if (window.__TAURI_INTERNALS__?.invoke) return window.__TAURI_INTERNALS__;
  return null;
}

function tauriEvent() {
  if (typeof window === 'undefined') return null;
  return window.__TAURI__?.event?.listen ? window.__TAURI__.event : null;
}

export function isDesktopApp() {
  return Boolean(tauriCore());
}

/**
 * 在 Tauri 桌面端调用系统原生文件或目录选择器；非桌面环境返回 null（回退 /api/fs/list 模态框）。
 * @param {{ allowDirectory?: boolean, pickMode?: 'file' | 'dir', title?: string }} opts
 * @returns {Promise<{ path: string, kind: 'file' | 'dir' } | null>}
 */
export async function pickNativePath({ allowDirectory = false, pickMode = 'file', title = '' } = {}) {
  const core = tauriCore();
  if (!core) return null;
  const directory = pickMode === 'dir' && allowDirectory;
  const selected = await core.invoke('pada_pick_path', {
    directory,
    title: title || (directory ? '选择作业项目目录' : '选择题目或源码文件'),
  });
  if (!selected || typeof selected !== 'string') {
    return { cancelled: true, path: '', kind: directory ? 'dir' : 'file' };
  }
  return { cancelled: false, path: selected, kind: directory ? 'dir' : 'file' };
}

/**
 * 在 Tauri 桌面端弹出原生保存对话框写入 Markdown；非桌面环境返回 null。
 * @returns {Promise<string | null>}
 */
export async function saveNativeMarkdown({ defaultName = 'pada-report.md', content = '' } = {}) {
  const core = tauriCore();
  if (!core) return null;
  const savedPath = await core.invoke('pada_save_markdown', {
    defaultName,
    content,
  });
  return typeof savedPath === 'string' && savedPath ? savedPath : '';
}

/**
 * 在 Tauri 桌面端使用系统默认浏览器打开 http/https 外链；返回是否已拦截处理。
 */
export async function openExternalUrl(url) {
  const core = tauriCore();
  if (!core || !/^https?:\/\//i.test(String(url || ''))) return false;
  await core.invoke('pada_open_external_url', { url });
  return true;
}

/**
 * 将拖放进窗口的本地路径归类为题目、测试用例、单文件源码或项目目录。
 * @param {{ path: string, is_dir?: boolean }} item
 */
export function classifyDroppedItem(item) {
  const path = String(item?.path || '').trim();
  if (!path) return null;
  if (item?.is_dir) {
    return { role: 'project', path };
  }
  const lower = path.toLowerCase();
  if (lower.endsWith('.md') || lower.endsWith('.txt')) {
    return { role: 'problem', path };
  }
  if (lower.endsWith('.json')) {
    return { role: 'tests', path };
  }
  if (/\.(rs|c|h|cc|cpp|cxx|hpp|hh|hxx|py)$/.test(lower)) {
    return { role: 'code', path };
  }
  return { role: 'code', path };
}

/**
 * 订阅 Tauri 2 原生拖放事件（payload 为 `{ items: [{ path, is_dir }] }`）；非桌面环境返回空卸载函数。
 */
export async function subscribeFileDrop(handler) {
  const ev = tauriEvent();
  if (!ev || typeof handler !== 'function') {
    return () => {};
  }
  const unlisten = await ev.listen('pada-file-drop', (event) => {
    const items = Array.isArray(event?.payload?.items) ? event.payload.items : [];
    if (items.length > 0) {
      handler(items);
    }
  });
  return typeof unlisten === 'function' ? unlisten : () => {};
}
