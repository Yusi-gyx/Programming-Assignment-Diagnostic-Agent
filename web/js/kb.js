// 04 Rust 官方知识库：区分「尚未同步」与「未命中」，手动同步明示需要联网，外链标 ↗。

import { escapeHtml, safeUrl } from './render.js';

export function createKbController(container, ctx) {
  const state = {
    status: null,
    query: '',
    hits: null,
  };

  async function refreshStatus() {
    try {
      state.status = await ctx.apiFetch('/api/kb/status');
      renderStatusOnly();
    } catch (err) {
      ctx.toast(`读取知识库状态失败：${err.message}`);
    }
  }

  function renderStatusOnly() {
    const box = container.querySelector('#kb-status-card');
    if (!box) return;
    if (!state.status) {
      box.innerHTML = '<div class="muted-text">正在读取知识库状态…</div>';
      return;
    }
    if (!state.status.synced) {
      box.innerHTML = `
        <div class="stack-sm">
          <div class="row-inline"><span class="tag tag-warn">尚未同步</span><strong>本地尚未建立 Rust 官方索引</strong></div>
          <div class="muted-text">普通作业诊断不会自动联网。如需在 Rust 第 3 级及以上提示中展示官方文档链接，请点击右上角手动同步（需要联网）或在终端运行 <code>pada kb sync rust-official</code>。</div>
        </div>
      `;
      return;
    }
    const sources = (state.status.sources || [])
      .map(
        (s) =>
          `<div class="muted-text">✓ ${escapeHtml(s.name)} · ${s.chunks} 个文档块 · 版本 ${escapeHtml(s.version)} · 许可 ${escapeHtml(s.license)}</div>`
      )
      .join('');
    box.innerHTML = `
      <div class="stack-sm">
        <div class="row-inline">
          <span class="tag tag-ok">已同步</span>
          <strong>共 ${Number(state.status.total_chunks || 0)} 个离线文档块${state.status.syncing ? '（后台同步中…）' : ''}</strong>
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
    if (state.status && !state.status.synced) {
      box.innerHTML = '<div class="notice-box warn">知识库尚未同步，暂时无法离线检索。请先点击上方「手动同步（需联网）」。</div>';
      return;
    }
    if (state.hits.length === 0) {
      box.innerHTML = `<div class="empty-block"><strong>未找到与「${escapeHtml(state.query)}」匹配的官方文档</strong><span class="muted-text">可尝试输入 Rust 错误码（如 E0382）或英文关键词（ownership、lifetime、borrowing）。</span></div>`;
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
          <div class="muted-text">${escapeHtml(h.source_name)} · 版本 ${escapeHtml(h.version)} · ${escapeHtml(h.reason)}</div>
          <div>${escapeHtml(h.summary)}</div>
        </article>`
      )
      .join('')}</div>`;
  }

  function render() {
    ctx.setBreadcrumb('官方知识库 / Rust');
    container.innerHTML = `
      <div class="editorial-header">
        <div>
          <h1 class="page-title">Rust 官方知识库</h1>
          <p class="page-subtitle">本地离线检索 The Rust Book、Rust Reference 与 rustc Error Index（仅用于 Rust）。</p>
        </div>
        <div class="editorial-header-actions">
          <button type="button" id="kb-refresh-btn" class="btn">刷新状态</button>
          <button type="button" id="kb-sync-btn" class="btn btn-primary">手动同步（需联网）</button>
        </div>
      </div>

      <div class="stack-lg">
        <div id="kb-status-card" class="surface-card"></div>

        <form id="kb-search-form" class="row-inline">
          <input id="kb-query-input" class="input-control" value="${escapeHtml(state.query)}" placeholder="输入 Rust 错误码（如 E0382）或关键词（如 所有权、borrowing）">
          <button type="submit" class="btn btn-primary">离线检索</button>
        </form>

        <div id="kb-results-box"></div>
      </div>
    `;

    renderStatusOnly();
    renderResultsOnly();

    container.querySelector('#kb-refresh-btn').onclick = refreshStatus;
    container.querySelector('#kb-sync-btn').onclick = async () => {
      try {
        await ctx.apiFetch('/api/kb/sync', { method: 'POST', body: { source: 'rust-official' } });
        ctx.toast('已启动后台联网同步，稍后点击「刷新状态」查看进度');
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
        const data = await ctx.apiFetch(`/api/kb/search?q=${encodeURIComponent(state.query)}`);
        state.hits = data.hits || [];
        renderResultsOnly();
      } catch (err) {
        ctx.toast(`检索失败：${err.message}`);
      }
    };
  }

  return {
    onActivate: () => {
      render();
      refreshStatus();
    },
  };
}
