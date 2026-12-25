// 04 历史与环境：页内分为「历史会话」与「环境检查」，明确区分只读回放与从第 1 级恢复重跑。

import { escapeHtml, languageLabel } from './render.js';

export function createHistoryController(container, ctx) {
  const state = {
    subtab: 'sessions', // 'sessions' | 'doctor'
    sessions: [],
    doctor: null,
    loading: false,
  };

  async function refresh() {
    state.loading = true;
    render();
    try {
      const [hist, doc] = await Promise.all([
        ctx.apiFetch('/api/history'),
        ctx.apiFetch('/api/doctor'),
      ]);
      state.sessions = hist.sessions || [];
      state.doctor = doc;
    } catch (err) {
      ctx.toast(`加载历史与环境失败：${err.message}`);
    }
    state.loading = false;
    render();
  }

  function renderSessionsHtml() {
    if (state.loading) return '<div class="muted-text">正在读取历史会话…</div>';
    if (state.sessions.length === 0) {
      return `
        <div class="empty-block">
          <strong>还没有自动保存的历史会话</strong>
          <button type="button" id="hist-goto-diagnose" class="btn btn-primary">开始诊断</button>
        </div>
      `;
    }
    return `<div class="stack-md">${state.sessions
      .map(
        (s) => `
        <article class="surface-card stack-sm">
          <div class="row-between">
            <div class="row-inline">
              <strong>#${s.index} ${escapeHtml(s.title)}</strong>
              <span class="tag">${escapeHtml(languageLabel(s.language))}</span>
              <span class="muted-text">${s.steps} 步 · ${escapeHtml(s.updated_text)}</span>
            </div>
          </div>
          <div class="muted-text mono">题目：${escapeHtml(s.problem)}</div>
          <div class="muted-text mono">代码：${escapeHtml(s.submission)}</div>
          <div class="row-inline">
            ${
              s.resumable
                ? `<button type="button" class="btn btn-compact btn-primary resume-btn" data-id="${escapeHtml(s.id)}">恢复并重新诊断</button>`
                : ''
            }
            <button type="button" class="btn btn-compact replay-btn" data-id="${escapeHtml(s.id)}">只读回放</button>
            <button type="button" class="btn btn-compact trace-btn" data-id="${escapeHtml(s.id)}">展开轨迹</button>
          </div>
        </article>`
      )
      .join('')}</div>`;
  }

  function renderDoctorHtml() {
    if (state.loading || !state.doctor) return '<div class="muted-text">正在检查本地工具链环境…</div>';
    const rows = (state.doctor.checks || [])
      .map((c) => {
        const cls = c.status === 'ok' ? 'tag-ok' : c.status === 'warning' ? 'tag-warn' : 'tag-err';
        const label = c.status === 'ok' ? '可用' : c.status === 'warning' ? '注意' : '缺失';
        return `
          <div class="surface-card row-between">
            <div class="stack-sm">
              <div class="row-inline">
                <strong>${escapeHtml(c.name)}</strong>
                <span class="tag ${cls}">${label}</span>
              </div>
              <div class="muted-text">${escapeHtml(c.detail)}</div>
            </div>
          </div>`;
      })
      .join('');
    return `
      <div class="stack-md">
        <div class="muted-text mono">数据目录：${escapeHtml(state.doctor.data_dir || '')}</div>
        ${rows}
      </div>
    `;
  }

  function render() {
    ctx.setBreadcrumb(
      state.subtab === 'doctor' ? '历史与环境 / 环境检查' : '历史与环境 / 历史会话'
    );
    container.innerHTML = `
      <div class="editorial-header">
        <div>
          <h1 class="page-title">历史与环境</h1>
          <p class="page-subtitle">「只读回放」不执行代码；「恢复并重新诊断」会重新运行工具链并从第 1 级开始。</p>
        </div>
        <button type="button" id="hist-refresh-btn" class="btn">刷新</button>
      </div>

      <div class="filter-strip">
        <div class="filter-tabs" role="tablist">
          <button type="button" class="filter-tab ${state.subtab === 'sessions' ? 'active' : ''}" data-subtab="sessions">历史会话（${state.sessions.length}）</button>
          <button type="button" class="filter-tab ${state.subtab === 'doctor' ? 'active' : ''}" data-subtab="doctor">环境检查</button>
        </div>
      </div>

      <div class="stack-lg">
        ${state.subtab === 'doctor' ? renderDoctorHtml() : renderSessionsHtml()}
      </div>
    `;

    container.querySelector('#hist-refresh-btn').onclick = refresh;
    container.querySelectorAll('[data-subtab]').forEach((btn) => {
      btn.onclick = () => {
        state.subtab = btn.dataset.subtab;
        render();
      };
    });

    const gotoDiag = container.querySelector('#hist-goto-diagnose');
    if (gotoDiag) gotoDiag.onclick = () => ctx.navigateTo({ tab: 'diagnose' });

    container.querySelectorAll('.resume-btn').forEach((btn) => {
      btn.onclick = () => ctx.startResumedSession(btn.dataset.id);
    });
    container.querySelectorAll('.replay-btn').forEach((btn) => {
      btn.onclick = async () => {
        try {
          const detail = await ctx.apiFetch(`/api/replay/${encodeURIComponent(btn.dataset.id)}`);
          const text = (detail.reports || []).join('\n\n────────────────────────\n\n') || '该会话暂无已保存报告。';
          ctx.showModal({
            triggerEl: btn,
            html: `
              <div class="row-between">
                <h2 id="modal-title" class="section-title">只读报告回放 · ${escapeHtml(detail.title)}</h2>
                <button type="button" class="btn btn-compact" id="rp-close">关闭</button>
              </div>
              <div class="muted-text">只读回放直接读取当时保存的报告，不会重新编译或调用模型。</div>
              <pre class="code-block wrap">${escapeHtml(text)}</pre>
            `,
            onMount: (root) => { root.querySelector('#rp-close').onclick = ctx.closeModal; },
          });
        } catch (err) {
          ctx.toast(err.message);
        }
      };
    });
    container.querySelectorAll('.trace-btn').forEach((btn) => {
      btn.onclick = async () => {
        try {
          const detail = await ctx.apiFetch(`/api/history/${encodeURIComponent(btn.dataset.id)}?full=1`);
          ctx.showModal({
            triggerEl: btn,
            html: `
              <div class="row-between">
                <h2 id="modal-title" class="section-title">执行轨迹 · ${escapeHtml(detail.title)}</h2>
                <button type="button" class="btn btn-compact" id="tr-close">关闭</button>
              </div>
              <pre class="code-block wrap">${escapeHtml(detail.trace)}</pre>
            `,
            onMount: (root) => { root.querySelector('#tr-close').onclick = ctx.closeModal; },
          });
        } catch (err) {
          ctx.toast(err.message);
        }
      };
    });
  }

  return {
    onActivate: (params = {}) => {
      if (params.subtab) state.subtab = params.subtab;
      refresh();
    },
  };
}
