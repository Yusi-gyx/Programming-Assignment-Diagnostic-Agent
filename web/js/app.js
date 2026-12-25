// PADA Web 主入口：左侧导航路由、主题/字号偏好、全局服务状态、可访问弹层与只读路径浏览器。

import { ICONS, hydrateIcons } from './icons.js';
import {
  isDesktopApp,
  openExternalUrl,
  pickNativePath,
  saveNativeMarkdown,
  subscribeFileDrop,
} from './desktop.js';
import { escapeHtml } from './render.js';
import { createDiagnoseController } from './diagnose.js';
import { createLearnController } from './learn.js';
import { createNotebookController } from './notebook.js';
import { createPracticeController } from './practice.js';
import { createKbController } from './kb.js';
import { createHistoryController } from './history.js';
import { createProgressController } from './progress.js';
import { createSettingsController } from './config.js';

const csrfToken = document.querySelector('meta[name="pada-csrf"]')?.content || '';
let commands = [];
try {
  commands = JSON.parse(document.querySelector('meta[name="pada-commands"]')?.content || '[]');
} catch {
  commands = [];
}

hydrateIcons(document);

// ==================== CSRF 安全 API 客户端 ====================
async function apiFetch(url, { method = 'GET', body = null } = {}) {
  const headers = {};
  if (method !== 'GET' && method !== 'HEAD') {
    headers['X-PADA-Token'] = csrfToken;
    headers['Content-Type'] = 'application/json';
  }
  const resp = await fetch(url, {
    method,
    headers,
    body: body !== null ? JSON.stringify(body) : undefined,
  });
  const text = await resp.text();
  let json = {};
  try {
    json = text ? JSON.parse(text) : {};
  } catch {
    json = { error: text };
  }
  if (!resp.ok) {
    throw new Error(json.error || `请求失败 (${resp.status})`);
  }
  return json;
}

// ==================== 主题与代码字号 ====================
let currentTheme = localStorage.getItem('pada-theme') || 'system';
let currentCodeSize = Number(localStorage.getItem('pada-code-size') || 15);

function effectiveDark() {
  if (currentTheme === 'dark') return true;
  if (currentTheme === 'light') return false;
  return window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches;
}

function applyTheme(theme) {
  currentTheme = ['light', 'dark', 'system'].includes(theme) ? theme : 'system';
  document.documentElement.dataset.theme = currentTheme;
  localStorage.setItem('pada-theme', currentTheme);
  const btn = document.getElementById('theme-toggle-btn');
  if (btn) {
    const dark = effectiveDark();
    btn.innerHTML = dark ? ICONS.sun : ICONS.moon;
    const label = dark ? '切换到浅色主题' : '切换到深色主题';
    btn.setAttribute('aria-label', label);
    btn.title = label;
  }
}

function applyCodeSize(size) {
  currentCodeSize = Math.max(10, Math.min(20, Math.round(Number(size) || 15)));
  document.documentElement.dataset.codeSize = String(currentCodeSize);
  localStorage.setItem('pada-code-size', String(currentCodeSize));
}

applyTheme(currentTheme);
applyCodeSize(currentCodeSize);

if (window.matchMedia) {
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
    if (currentTheme === 'system') applyTheme('system');
  });
}

document.getElementById('theme-toggle-btn').onclick = () => {
  applyTheme(effectiveDark() ? 'light' : 'dark');
};

// ==================== 状态、面包屑、读屏与 Toast ====================
let toastTimer = null;
function toast(message) {
  const el = document.getElementById('toast');
  if (!el) return;
  el.textContent = message;
  el.classList.add('visible');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('visible'), 3600);
}

function announce(message) {
  const el = document.getElementById('sr-announcer');
  if (!el) return;
  el.textContent = '';
  requestAnimationFrame(() => {
    el.textContent = message;
  });
}

function setBreadcrumb(text) {
  const el = document.getElementById('breadcrumb');
  if (!el) return;
  const parts = String(text).split('/').map((s) => s.trim());
  el.innerHTML = parts
    .map((p, idx) =>
      idx === parts.length - 1
        ? `<span class="breadcrumb-current">${escapeHtml(p)}</span>`
        : `${escapeHtml(p)} / `
    )
    .join('');
}

function setServiceStatus(state, text) {
  const el = document.getElementById('service-status');
  const txt = document.getElementById('service-status-text');
  if (el) el.dataset.state = state;
  if (txt) txt.textContent = text;
}

function setBackgroundStage(label) {
  const pill = document.getElementById('nav-bg-stage');
  if (!pill) return;
  if (label && activeTab !== 'diagnose') {
    pill.textContent = label;
    pill.classList.remove('hidden');
  } else {
    pill.textContent = '';
    pill.classList.add('hidden');
  }
}

// ==================== 可访问弹层（关闭后归还焦点） ====================
let modalTriggerEl = null;

function showModal({ html, onMount, triggerEl = null }) {
  modalTriggerEl = triggerEl || document.activeElement;
  const root = document.getElementById('modal-root');
  root.innerHTML = `<div class="modal-card">${html}</div>`;
  root.classList.remove('hidden');
  if (onMount) onMount(root);
  const firstFocusable = root.querySelector('button, input, textarea, select, [tabindex]');
  if (firstFocusable) firstFocusable.focus();
}

function closeModal() {
  const root = document.getElementById('modal-root');
  root.classList.add('hidden');
  root.innerHTML = '';
  if (modalTriggerEl && typeof modalTriggerEl.focus === 'function') {
    modalTriggerEl.focus();
  }
  modalTriggerEl = null;
}

function openConfirmModal({ title, body, confirmLabel = '确认', danger = false, triggerEl = null, onConfirm }) {
  showModal({
    triggerEl,
    html: `
      <h2 id="modal-title" class="section-title">${escapeHtml(title)}</h2>
      <div class="muted-text">${escapeHtml(body)}</div>
      <div class="row-inline">
        <button type="button" id="confirm-ok" class="btn ${danger ? 'btn-danger' : 'btn-primary'}">${escapeHtml(confirmLabel)}</button>
        <button type="button" id="confirm-cancel" class="btn">取消</button>
      </div>
    `,
    onMount: (root) => {
      root.querySelector('#confirm-cancel').onclick = closeModal;
      root.querySelector('#confirm-ok').onclick = () => {
        closeModal();
        if (onConfirm) onConfirm();
      };
    },
  });
}

document.getElementById('modal-root').addEventListener('click', (e) => {
  if (e.target.id === 'modal-root') closeModal();
});

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    const root = document.getElementById('modal-root');
    if (!root.classList.contains('hidden')) {
      closeModal();
    } else {
      closeDrawer();
    }
  }
});

// ==================== 只读本地文件浏览器（桌面端优先原生对话框） ====================
async function openPathBrowser({
  triggerEl = null,
  allowDirectory = false,
  pickMode = 'file',
  title = '',
  onSelect,
}) {
  if (isDesktopApp()) {
    try {
      const picked = await pickNativePath({ allowDirectory, pickMode, title });
      if (picked) {
        if (!picked.cancelled && picked.path) {
          onSelect({ path: picked.path, kind: picked.kind });
        }
        return;
      }
    } catch (err) {
      toast(`打开系统选择器失败，已切换目录浏览：${err.message}`);
    }
  }
  let currentPath = '';
  async function load(dir) {
    try {
      const data = await apiFetch(`/api/fs/list?path=${encodeURIComponent(dir || '')}`);
      currentPath = data.cwd;
      const entriesHtml =
        (data.entries || [])
          .map(
            (entry) => `
            <button type="button" class="fs-entry" data-kind="${escapeHtml(entry.kind)}" data-path="${escapeHtml(entry.path)}">
              <span class="nav-icon" aria-hidden="true">${entry.kind === 'dir' ? ICONS.folder : ICONS.file}</span>
              <span class="mono">${escapeHtml(entry.name)}</span>
            </button>`
          )
          .join('') || '<div class="empty-block">空目录</div>';

      showModal({
        triggerEl,
        html: `
          <div class="row-between">
            <div>
              <h2 id="modal-title" class="section-title">选择本机文件或目录</h2>
              <div class="muted-text mono">${escapeHtml(currentPath)}</div>
            </div>
            <div class="row-inline">
              ${data.parent ? '<button type="button" id="fs-up" class="btn btn-compact">上一级</button>' : ''}
              ${allowDirectory ? '<button type="button" id="fs-pick-dir" class="btn btn-compact btn-primary">选择当前目录</button>' : ''}
              <button type="button" id="fs-close" class="btn btn-compact">关闭</button>
            </div>
          </div>
          <div class="muted-text">列出运行 PADA 服务所在电脑的本地路径（仅只读浏览，不上传文件）。</div>
          <div class="fs-list">${entriesHtml}</div>
        `,
        onMount: (root) => {
          root.querySelector('#fs-close').onclick = closeModal;
          const up = root.querySelector('#fs-up');
          if (up) up.onclick = () => load(data.parent);
          const pickDir = root.querySelector('#fs-pick-dir');
          if (pickDir) {
            pickDir.onclick = () => {
              closeModal();
              onSelect({ path: currentPath, kind: 'dir' });
            };
          }
          root.querySelectorAll('.fs-entry').forEach((row) => {
            row.onclick = () => {
              if (row.dataset.kind === 'dir') {
                load(row.dataset.path);
              } else {
                closeModal();
                onSelect({ path: row.dataset.path, kind: 'file' });
              }
            };
          });
        },
      });
    } catch (err) {
      toast(`浏览目录失败：${err.message}`);
    }
  }
  await load('');
}

// ==================== 移动端侧栏抽屉 ====================
const sidebar = document.getElementById('app-sidebar');
const backdrop = document.getElementById('sidebar-backdrop');
const menuBtn = document.getElementById('menu-toggle-btn');

function openDrawer() {
  sidebar.classList.add('open');
  backdrop.classList.remove('hidden');
  menuBtn.setAttribute('aria-expanded', 'true');
}

function closeDrawer() {
  sidebar.classList.remove('open');
  backdrop.classList.add('hidden');
  menuBtn.setAttribute('aria-expanded', 'false');
}

menuBtn.onclick = () => (sidebar.classList.contains('open') ? closeDrawer() : openDrawer());
backdrop.onclick = closeDrawer;

// ==================== 页面控制器与导航 ====================
let activeTab = 'diagnose';
const controllers = {};

const ctx = {
  commands,
  apiFetch,
  toast,
  announce,
  setBreadcrumb,
  setServiceStatus,
  setBackgroundStage,
  showModal,
  closeModal,
  openConfirmModal,
  openPathBrowser,
  isDesktopApp,
  saveNativeMarkdown,
  subscribeFileDrop,
  getTheme: () => currentTheme,
  setTheme: applyTheme,
  getCodeSize: () => currentCodeSize,
  setCodeSize: applyCodeSize,
  hasActiveDiagnoseSession: () => controllers.diagnose?.isActiveSession() || false,
  startResumedSession: (id) => {
    navigateTo({ tab: 'diagnose' });
    controllers.diagnose.resumeSession(id);
  },
  navigateTo,
};

controllers.diagnose = createDiagnoseController(document.getElementById('view-diagnose'), ctx);
controllers.learn = createLearnController(document.getElementById('view-learn'), ctx);
controllers.notebook = createNotebookController(document.getElementById('view-notebook'), ctx);
controllers.practice = createPracticeController(document.getElementById('view-practice'), ctx);
controllers.kb = createKbController(document.getElementById('view-kb'), ctx);
controllers.history = createHistoryController(document.getElementById('view-history'), ctx);
controllers.progress = createProgressController(document.getElementById('view-progress'), ctx);
controllers.settings = createSettingsController(document.getElementById('view-settings'), ctx);

function navigateTo({ tab, triggerRecheck = false, ...params }) {
  if (!controllers[tab]) return;
  activeTab = tab;
  closeDrawer();
  document.querySelectorAll('.nav-item[data-tab]').forEach((btn) => {
    const isCurrent = btn.dataset.tab === tab;
    btn.classList.toggle('active', isCurrent);
    btn.setAttribute('aria-current', isCurrent ? 'page' : 'false');
  });
  document.querySelectorAll('.view-panel').forEach((panel) => {
    panel.classList.toggle('active', panel.id === `view-${tab}`);
  });
  if (tab === 'diagnose') {
    setBackgroundStage('');
  }
  controllers[tab].onActivate(params);
  if (tab === 'diagnose' && triggerRecheck) {
    controllers.diagnose.requestRecheck();
  }
  window.scrollTo({ top: 0 });
}

document.querySelectorAll('.nav-item[data-tab]').forEach((btn) => {
  btn.onclick = () => navigateTo({ tab: btn.dataset.tab });
});

// 桌面端拦截外链，改由系统默认浏览器打开，避免主窗口跳离应用。
document.addEventListener('click', (e) => {
  if (!isDesktopApp()) return;
  const anchor = e.target?.closest?.('a[target="_blank"]');
  if (!anchor) return;
  const href = anchor.getAttribute('href') || '';
  if (/^https?:\/\//i.test(href)) {
    e.preventDefault();
    openExternalUrl(href).catch((err) => toast(`无法打开外链：${err.message}`));
  }
});

// 轻量服务健康检测（仅反映服务可达性）
apiFetch('/api/health')
  .then((res) =>
    setServiceStatus('online', res?.desktop || isDesktopApp() ? '桌面本地引擎' : '本地服务')
  )
  .catch(() => setServiceStatus('offline', '服务不可达'));
