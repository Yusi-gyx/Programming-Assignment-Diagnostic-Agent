// 04 多语言官方知识库：支持 Rust / C / C++ / Python 严格隔离的本地离线检索与手动同步，外链标 ↗。

import { escapeHtml, safeUrl } from './render.js';

const KB_LANGS = [
  {
    key: 'rust',
    label: 'Rust',
    sourceId: 'rust-official',
    desc: 'The Rust Book、Rust Reference 与 rustc Error Index（MIT / Apache-2.0）',
    placeholder: '输入 Rust 错误码（如 E0382）或关键词（如 所有权、borrowing）',
    emptyHint: '可尝试输入 Rust 错误码（如 E0382）或关键词（ownership、lifetime、borrowing）。',
  },
  {
    key: 'c',
    label: 'C',
    sourceId: 'c-official',
    desc: 'The GNU C Reference Manual（GFDL-1.3-or-later）',
    placeholder: '输入 C 关键词（如 指针、pointer、数组、malloc、string）',
    emptyHint: '可尝试输入 pointer、array、malloc、struct、typedef 等关键词。',
  },
  {
    key: 'cpp',
    label: 'C++',
    sourceId: 'cpp-official',
    desc: 'ISO C++ Core Guidelines（MIT）',
    placeholder: '输入 C++ 关键词或条款（如 引用、RAII、template、vector、F.16）',
    emptyHint: '可尝试输入 reference、const、template、RAII、smart pointer、vector 等关键词。',
  },
  {
    key: 'python',
    label: 'Python',
    sourceId: 'python-official',
    desc: 'Python 3 Built-in Exceptions 与 Official Tutorial（PSF-2.0 / 0BSD）',
    placeholder: '输入 Python 异常名（如 IndexError、KeyError）或关键词（如 列表、迭代器）',
    emptyHint: '可尝试输入 IndexError、ZeroDivisionError、KeyError、list、generator、class。',
  },
];

function langMeta(key) {
  const norm = String(key || 'rust').toLowerCase();
  return KB_LANGS.find((l) => l.key === norm) || KB_LANGS[0];
}

export function createKbController(container, ctx) {
  const state = {
    language: 'rust',
    status: null,
    query: '',
    hits: null,
  };

  function currentLangStatus() {
    if (!state.status) return null;
    const list = state.status.languages || [];
    const found = list.find((item) => String(item.language || '').toLowerCase() === state.language);
    if (found) return found;
    if (state.language === 'rust') {
      return {
        language: 'rust',
        source_id: 'rust-official',
        synced: Boolean(state.status.synced),
        sources: state.status.sources || [],
        total_chunks: Number(state.status.total_chunks || 0),
      };
    }
    return {
      language: state.language,
      source_id: langMeta(state.language).sourceId,
      synced: false,
      sources: [],
      total_chunks: 0,
    };
  }

  async function refreshStatus() {
    try {
      state.status = await ctx.apiFetch('/api/kb/status');
      renderStatusOnly();
      renderLangTabs();
    } catch (err) {
      ctx.toast(`读取知识库状态失败：${err.message}`);
    }
  }

  function renderLangTabs() {
    const slot = container.querySelector('#kb-lang-tabs');
    if (!slot) return;
    const langs = state.status?.languages || [];
    slot.innerHTML = KB_LANGS.map((m) => {
      const st = langs.find((item) => String(item.language || '').toLowerCase() === m.key);
      const badge = st?.synced ? ' ✓' : '';
      return `<button type="button" class="pill-btn ${state.language === m.key ? 'active' : ''}" data-kb-lang="${m.key}" aria-pressed="${state.language === m.key}">${escapeHtml(m.label)}${badge}</button>`;
    }).join('');
    slot.querySelectorAll('[data-kb-lang]').forEach((btn) => {
      btn.onclick = () => {
        const next = btn.dataset.kbLang;
        if (next === state.language) return;
        state.language = next;
        state.hits = null;
        render();
      };
    });
  }

  function renderStatusOnly() {
    const box = container.querySelector('#kb-status-card');
    if (!box) return;
    if (!state.status) {
      box.innerHTML = '<div class="muted-text">正在读取知识库状态…</div>';
      return;
    }
    const meta = langMeta(state.language);
    const st = currentLangStatus();
    if (!st || !st.synced) {
      box.innerHTML = `
        <div class="stack-sm">
          <div class="row-inline">
            <span class="tag tag-warn">尚未同步</span>
            <strong>本地尚未建立 ${escapeHtml(meta.label)} 官方索引</strong>
          </div>
          <div class="muted-text">普通作业诊断不会自动联网。如需在 ${escapeHtml(meta.label)} 第 3 级及以上提示中展示官方文档链接，请点击右上角手动同步（需联网）或在终端运行 <code>pada kb sync ${escapeHtml(meta.sourceId)}</code>。</div>
        </div>
      `;
      return;
    }
    const sources = (st.sources || [])
      .map(
        (s) =>
          `<div class="muted-text">✓ ${escapeHtml(s.name)} · ${Number(s.chunks || 0)} 个文档块 · 版本 ${escapeHtml(s.version)} · 许可 ${escapeHtml(s.license)}</div>`
      )
      .join('');
    box.innerHTML = `
      <div class="stack-sm">
        <div class="row-inline">
          <span class="tag tag-ok">已同步</span>
          <strong>${escapeHtml(meta.label)} · 共 ${Number(st.total_chunks || 0)} 个离线文档块${state.status.syncing ? '（后台同步中…）' : ''}</strong>
        </div>
        ${sources}
      </div>
    `;
  }

  function renderResultsOnly() {
    const box = container.querySelector('#kb-results-box');
    if (!box) return;
    if (state.hits === null) {
      box.innerHTML = '';
      return;
    }
    const meta = langMeta(state.language);
    const st = currentLangStatus();
    if (st && !st.synced) {
      box.innerHTML = `<div class="notice-box warn">${escapeHtml(meta.label)} 官方知识库尚未同步，暂时无法离线检索。请先点击上方「同步 ${escapeHtml(meta.label)}（需联网）」。</div>`;
      return;
    }
    if (state.hits.length === 0) {
      box.innerHTML = `<div class="empty-block"><strong>未在 ${escapeHtml(meta.label)} 官方文档中找到「${escapeHtml(state.query)}」</strong><span class="muted-text">${escapeHtml(meta.emptyHint)}</span></div>`;
      return;
    }
    box.innerHTML = `<div class="stack-md">${state.hits
      .map(
        (h) => `
        <article class="surface-card stack-sm">
          <div class="row-between">
            <strong><a href="${safeUrl(h.url)}" target="_blank" rel="noopener noreferrer">${escapeHtml(h.section)} ↗</a></strong>
            <span class="tag">相关度 ${Number(h.score || 0).toFixed(1)}</span>
          </div>
          <div class="muted-text">${escapeHtml(h.source_name)} · 版本 ${escapeHtml(h.version)} · 许可 ${escapeHtml(h.license)} · ${escapeHtml(h.reason)}</div>
          <div>${escapeHtml(h.summary)}</div>
        </article>`
      )
      .join('')}</div>`;
  }

  function render() {
    const meta = langMeta(state.language);
    ctx.setBreadcrumb(`官方知识库 / ${meta.label}`);
    container.innerHTML = `
      <div class="editorial-header">
        <div>
          <h1 class="page-title">${escapeHtml(meta.label)} 官方知识库</h1>
          <p class="page-subtitle">严格按语言隔离的本地离线文档索引：${escapeHtml(meta.desc)}。</p>
        </div>
        <div class="editorial-header-actions">
          <button type="button" id="kb-refresh-btn" class="btn">刷新状态</button>
          <button type="button" id="kb-sync-btn" class="btn btn-primary">同步 ${escapeHtml(meta.label)}（需联网）</button>
          <button type="button" id="kb-sync-all-btn" class="btn">同步全部四语言</button>
        </div>
      </div>

      <div class="stack-lg">
        <div id="kb-lang-tabs" class="pill-group" role="group" aria-label="选择知识库语言"></div>
        <div id="kb-status-card" class="surface-card"></div>

        <form id="kb-search-form" class="row-inline">
          <input id="kb-query-input" class="input-control" value="${escapeHtml(state.query)}" placeholder="${escapeHtml(meta.placeholder)}">
          <button type="submit" class="btn btn-primary">离线检索</button>
        </form>

        <div id="kb-results-box"></div>
      </div>
    `;

    renderLangTabs();
    renderStatusOnly();
    renderResultsOnly();

    container.querySelector('#kb-refresh-btn').onclick = refreshStatus;
    container.querySelector('#kb-sync-btn').onclick = async () => {
      try {
        await ctx.apiFetch('/api/kb/sync', { method: 'POST', body: { source: meta.sourceId } });
        ctx.toast(`已启动 ${meta.label}（${meta.sourceId}）后台联网同步，稍后点击「刷新状态」查看进度`);
        refreshStatus();
      } catch (err) {
        ctx.toast(err.message);
      }
    };
    container.querySelector('#kb-sync-all-btn').onclick = async () => {
      try {
        await ctx.apiFetch('/api/kb/sync', { method: 'POST', body: { source: 'all' } });
        ctx.toast('已启动四语言官方知识库后台联网同步，稍后点击「刷新状态」查看进度');
        refreshStatus();
      } catch (err) {
        ctx.toast(err.message);
      }
    };
    container.querySelector('#kb-search-form').onsubmit = async (e) => {
      e.preventDefault();
      state.query = container.querySelector('#kb-query-input').value.trim();
      if (!state.query) return;
      try {
        const data = await ctx.apiFetch(
          `/api/kb/search?language=${encodeURIComponent(state.language)}&q=${encodeURIComponent(state.query)}`
        );
        state.hits = data.hits || [];
        renderResultsOnly();
      } catch (err) {
        ctx.toast(`检索失败：${err.message}`);
      }
    };
  }

  return {
    onActivate: (params = {}) => {
      if (params && params.language) {
        state.language = langMeta(params.language).key;
        state.hits = null;
      }
      render();
      refreshStatus();
    },
  };
}
