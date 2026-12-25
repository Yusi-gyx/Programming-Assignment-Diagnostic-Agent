// 03 错题本复盘（Master-Detail，左侧筛选列表保留滚动位置，右侧并列呈现修复前后 Diff、我的笔记与同类练习）。

import { ART_NOTEBOOK_RIDGES, ICONS } from './icons.js';
import { escapeHtml, languageLabel, renderDiffHtml } from './render.js';

export function createNotebookController(container, ctx) {
  const state = {
    langFilter: '',
    statusFilter: '', // '' | 'open' | 'resolved'
    stats: { total: 0, open: 0, resolved: 0 },
    entries: [],
    selectedId: null,
    draftNote: '',
    dirty: false,
    saving: false,
    savedNotice: false,
    mobilePane: 'list', // 'list' | 'detail'
    listScrollTop: 0,
    loaded: false,
  };

  function selectedEntry() {
    return state.entries.find((e) => e.id === state.selectedId) || null;
  }

  async function fetchEntries() {
    const qs = new URLSearchParams();
    if (state.langFilter) qs.set('language', state.langFilter);
    if (state.statusFilter) qs.set('status', state.statusFilter);
    try {
      const data = await ctx.apiFetch(`/api/notebook?${qs.toString()}`);
      state.stats = data.stats || { total: 0, open: 0, resolved: 0 };
      state.entries = data.entries || [];
      state.loaded = true;

      const current = selectedEntry();
      if (!current) {
        const first = state.entries[0] || null;
        state.selectedId = first ? first.id : null;
        state.draftNote = first ? first.personal_note || '' : '';
        state.dirty = false;
        state.savedNotice = false;
      }
      render();
    } catch (err) {
      ctx.toast(`加载错题本失败：${err.message}`);
    }
  }

  function selectEntryWithGuard(nextId, triggerEl) {
    if (nextId === state.selectedId) {
      state.mobilePane = 'detail';
      render();
      return;
    }
    const proceed = () => {
      const listEl = container.querySelector('.master-list');
      if (listEl) state.listScrollTop = listEl.scrollTop;
      const target = state.entries.find((e) => e.id === nextId) || null;
      state.selectedId = target ? target.id : null;
      state.draftNote = target ? target.personal_note || '' : '';
      state.dirty = false;
      state.savedNotice = false;
      state.mobilePane = 'detail';
      render();
    };

    if (!state.dirty) {
      proceed();
      return;
    }

    ctx.showModal({
      triggerEl,
      html: `
        <h2 id="modal-title" class="section-title">有未保存的笔记</h2>
        <p class="muted-text">切换错题前，要如何处理当前尚未保存的笔记修改？</p>
        <div class="row-inline">
          <button type="button" class="btn btn-primary" id="guard-save">保存并切换</button>
          <button type="button" class="btn btn-danger" id="guard-discard">放弃修改</button>
          <button type="button" class="btn" id="guard-stay">继续编辑</button>
        </div>
      `,
      onMount: (root) => {
        root.querySelector('#guard-stay').onclick = ctx.closeModal;
        root.querySelector('#guard-discard').onclick = () => {
          ctx.closeModal();
          proceed();
        };
        root.querySelector('#guard-save').onclick = async () => {
          const ok = await saveCurrentNote();
          ctx.closeModal();
          if (ok) proceed();
        };
      },
    });
  }

  async function saveCurrentNote() {
    const entry = selectedEntry();
    if (!entry || state.saving) return false;
    state.saving = true;
    renderDetailOnly();
    try {
      await ctx.apiFetch(`/api/notebook/${encodeURIComponent(entry.id)}/note`, {
        method: 'POST',
        body: { note: state.draftNote.trim() },
      });
      entry.personal_note = state.draftNote.trim();
      state.dirty = false;
      state.saving = false;
      state.savedNotice = true;
      renderDetailOnly();
      return true;
    } catch (err) {
      state.saving = false;
      ctx.toast(`保存失败（草稿已保留）：${err.message}`);
      renderDetailOnly();
      return false;
    }
  }

  function renderDetailHtml() {
    const entry = selectedEntry();
    if (!entry) {
      return '<div class="empty-block">从左侧选择一条错题开始复盘。</div>';
    }
    const isResolved = entry.status === 'resolved';
    const statusPill = isResolved
      ? `<span class="tag tag-ok">${ICONS.check} 已解决</span>`
      : `<span class="tag tag-warn">待巩固</span>`;
    const subParts = [languageLabel(entry.language)];
    if (Array.isArray(entry.knowledge_points) && entry.knowledge_points.length > 0) {
      subParts.push(entry.knowledge_points.join('、'));
    }
    if (entry.error_code) subParts.push(entry.error_code);

    let codeSection = '';
    if (entry.code_diff) {
      codeSection =
        `<div class="stack-sm">` +
          `<h3 class="section-title">修复前后</h3>` +
          renderDiffHtml(entry.code_diff) +
        `</div>`;
    } else if (entry.before_code) {
      codeSection =
        `<div class="stack-sm">` +
          `<h3 class="section-title">出错时的代码</h3>` +
          `<pre class="code-block">${escapeHtml(entry.before_code)}</pre>` +
        `</div>`;
    }

    const kpKey = Array.isArray(entry.knowledge_point_keys) && entry.knowledge_point_keys.length > 0
      ? entry.knowledge_point_keys[0]
      : '';

    return `
      <button type="button" id="nb-mobile-back" class="text-link-btn mobile-only">← 返回错题列表</button>
      <div class="detail-head">
        <div>
          <div class="detail-title-row">
            <h2 class="page-title">${escapeHtml(entry.assignment_title)}</h2>
            ${statusPill}
          </div>
          <div class="detail-subline">${escapeHtml(subParts.join('  /  '))}</div>
        </div>
        <div class="detail-art">${ART_NOTEBOOK_RIDGES}</div>
      </div>

      ${codeSection}

      <div class="stack-sm">
        <label class="section-title" for="nb-note-textarea">我的笔记</label>
        <textarea id="nb-note-textarea" class="textarea-control" rows="4" placeholder="当时的想法是什么？下次先检查哪一步？">${escapeHtml(state.draftNote)}</textarea>
      </div>

      <div class="note-actions-row">
        <button type="button" id="nb-save-note-btn" class="btn btn-primary" ${!state.dirty || state.saving ? 'disabled' : ''}>${state.saving ? '正在保存…' : '保存笔记'}</button>
        ${state.savedNotice ? '<span class="saved-indicator">已保存</span>' : ''}
        <button type="button" id="nb-similar-practice-btn" class="text-link-btn" data-lang="${escapeHtml(String(entry.language || '').toLowerCase())}" data-point="${escapeHtml(kpKey)}">同类练习 →</button>
      </div>
    `;
  }

  function renderDetailOnly() {
    const pane = container.querySelector('#nb-detail-pane');
    if (!pane) return;
    pane.innerHTML = renderDetailHtml();
    bindDetailEvents();
  }

  function bindDetailEvents() {
    const pane = container.querySelector('#nb-detail-pane');
    if (!pane) return;
    const backBtn = pane.querySelector('#nb-mobile-back');
    if (backBtn) {
      backBtn.onclick = () => {
        state.mobilePane = 'list';
        render();
      };
    }
    const ta = pane.querySelector('#nb-note-textarea');
    const saveBtn = pane.querySelector('#nb-save-note-btn');
    if (ta && saveBtn) {
      ta.oninput = () => {
        const entry = selectedEntry();
        state.draftNote = ta.value;
        state.dirty = ta.value.trim() !== (entry?.personal_note || '').trim();
        if (state.dirty) state.savedNotice = false;
        saveBtn.disabled = !state.dirty || state.saving;
        const savedTag = pane.querySelector('.saved-indicator');
        if (savedTag && state.dirty) savedTag.remove();
      };
      saveBtn.onclick = saveCurrentNote;
    }
    const simBtn = pane.querySelector('#nb-similar-practice-btn');
    if (simBtn) {
      simBtn.onclick = () => {
        ctx.navigateTo({
          tab: 'practice',
          language: simBtn.dataset.lang,
          knowledgePoint: simBtn.dataset.point,
        });
      };
    }
  }

  function render() {
    ctx.setBreadcrumb('错题本 / 复盘');
    const filtered = Boolean(state.langFilter || state.statusFilter);
    const hasAnyTotal = Number(state.stats.total || 0) > 0;

    let bodyHtml = '';
    if (!hasAnyTotal && state.entries.length === 0) {
      bodyHtml = `
        <div class="empty-block">
          <strong>还没有错题记录</strong>
          <p class="muted-text">完成一次作业诊断后会自动沉淀到这里，也可以从已有历史会话回填。</p>
          <div class="row-inline">
            <button type="button" class="btn btn-primary" id="nb-empty-diagnose">开始诊断</button>
            <button type="button" class="btn" id="nb-empty-backfill">从历史回填</button>
          </div>
        </div>
      `;
    } else if (state.entries.length === 0) {
      bodyHtml = `
        <div class="empty-block">
          <strong>当前筛选条件下没有错题</strong>
          <button type="button" class="btn" id="nb-clear-filters">清除筛选</button>
        </div>
      `;
    } else {
      const rowsHtml = state.entries
        .map((e) => {
          const active = e.id === state.selectedId;
          const metaParts = [languageLabel(e.language)];
          if (e.error_code) metaParts.push(e.error_code);
          const circle =
            e.status === 'resolved'
              ? `<span class="status-circle resolved" aria-label="已解决">${ICONS.checkCircle}</span>`
              : `<span class="status-circle open" aria-label="待巩固"></span>`;
          return `
            <button type="button" class="master-row ${active ? 'active' : ''}" data-nb-id="${escapeHtml(e.id)}">
              <div class="master-row-copy">
                <div class="master-row-title">${escapeHtml(e.assignment_title)}</div>
                <div class="master-row-meta">${escapeHtml(metaParts.join(' · '))}</div>
              </div>
              ${circle}
            </button>
          `;
        })
        .join('');

      bodyHtml = `
        <div class="master-detail" data-mobile-pane="${state.mobilePane}">
          <div class="master-list" role="listbox" aria-label="错题列表">${rowsHtml}</div>
          <div id="nb-detail-pane" class="detail-pane">${renderDetailHtml()}</div>
        </div>
      `;
    }

    container.innerHTML = `
      <div class="editorial-header">
        <h1 class="page-title">错题本</h1>
        <div class="editorial-header-actions">
          <button type="button" id="nb-backfill-btn" class="btn btn-compact">从历史回填</button>
          <button type="button" id="nb-export-btn" class="btn">${ICONS.download}<span>导出 Markdown</span></button>
        </div>
      </div>

      <div class="filter-strip">
        <div class="filter-tabs" role="tablist" aria-label="错题状态筛选">
          <button type="button" class="filter-tab ${state.statusFilter === '' ? 'active' : ''}" data-nb-status="">全部 ${Number(state.stats.total || 0)}</button>
          <button type="button" class="filter-tab ${state.statusFilter === 'open' ? 'active' : ''}" data-nb-status="open">待巩固 ${Number(state.stats.open || 0)}</button>
          <button type="button" class="filter-tab ${state.statusFilter === 'resolved' ? 'active' : ''}" data-nb-status="resolved">已解决 ${Number(state.stats.resolved || 0)}</button>
        </div>
        <div class="filter-right">
          ${filtered ? `<span class="muted-text">当前显示 ${state.entries.length} 条</span>` : ''}
          <select id="nb-lang-select" class="select-control filter-select" aria-label="按语言筛选">
            <option value="" ${state.langFilter === '' ? 'selected' : ''}>全部语言</option>
            <option value="rust" ${state.langFilter === 'rust' ? 'selected' : ''}>Rust</option>
            <option value="c" ${state.langFilter === 'c' ? 'selected' : ''}>C</option>
            <option value="cpp" ${state.langFilter === 'cpp' ? 'selected' : ''}>C++</option>
            <option value="python" ${state.langFilter === 'python' ? 'selected' : ''}>Python</option>
          </select>
        </div>
      </div>

      ${bodyHtml}
    `;

    // 恢复左侧列表滚动位置
    const listEl = container.querySelector('.master-list');
    if (listEl) listEl.scrollTop = state.listScrollTop;

    container.querySelectorAll('[data-nb-status]').forEach((btn) => {
      btn.onclick = () => {
        state.statusFilter = btn.dataset.nbStatus;
        state.listScrollTop = 0;
        fetchEntries();
      };
    });

    container.querySelector('#nb-lang-select').onchange = (e) => {
      state.langFilter = e.target.value;
      state.listScrollTop = 0;
      fetchEntries();
    };

    const doBackfill = async () => {
      try {
        const res = await ctx.apiFetch('/api/notebook/backfill', { method: 'POST', body: {} });
        ctx.toast(`已从历史会话回填 ${res.imported} 条错题`);
        await fetchEntries();
      } catch (err) {
        ctx.toast(err.message);
      }
    };

    container.querySelector('#nb-backfill-btn').onclick = doBackfill;
    const emptyBackfill = container.querySelector('#nb-empty-backfill');
    if (emptyBackfill) emptyBackfill.onclick = doBackfill;

    const emptyDiag = container.querySelector('#nb-empty-diagnose');
    if (emptyDiag) emptyDiag.onclick = () => ctx.navigateTo({ tab: 'diagnose' });

    const clearBtn = container.querySelector('#nb-clear-filters');
    if (clearBtn) {
      clearBtn.onclick = () => {
        state.langFilter = '';
        state.statusFilter = '';
        fetchEntries();
      };
    }

    container.querySelector('#nb-export-btn').onclick = async (e) => {
      const triggerEl = e.currentTarget;
      try {
        const qs = state.langFilter ? `?language=${encodeURIComponent(state.langFilter)}` : '';
        const data = await ctx.apiFetch(`/api/notebook/export${qs}`);
        const md = data.markdown || '';
        const scopeDesc = state.langFilter
          ? `导出当前语言（${languageLabel(state.langFilter)}）的全部状态错题。`
          : '导出全部语言的全部状态错题（状态筛选不影响导出范围）。';
        const desktopSaveBtn =
          typeof ctx.isDesktopApp === 'function' && ctx.isDesktopApp()
            ? '<button type="button" class="btn btn-compact btn-primary" id="nb-exp-save-native">保存到本地文件</button>'
            : '';
        ctx.showModal({
          triggerEl,
          html: `
            <div class="row-between">
              <h2 id="modal-title" class="section-title">导出错题本 Markdown</h2>
              <div class="row-inline">
                ${desktopSaveBtn}
                <button type="button" class="btn btn-compact" id="nb-exp-close">关闭</button>
              </div>
            </div>
            <div class="muted-text">${escapeHtml(scopeDesc)}</div>
            <textarea class="code-editor" readonly>${escapeHtml(md)}</textarea>
          `,
          onMount: (root) => {
            root.querySelector('#nb-exp-close').onclick = ctx.closeModal;
            const saveBtn = root.querySelector('#nb-exp-save-native');
            if (saveBtn && typeof ctx.saveNativeMarkdown === 'function') {
              saveBtn.onclick = async () => {
                try {
                  const defaultName = state.langFilter
                    ? `pada-notebook-${state.langFilter}.md`
                    : 'pada-notebook.md';
                  const saved = await ctx.saveNativeMarkdown({ defaultName, content: md });
                  if (saved) ctx.toast(`错题本已保存到：${saved}`);
                } catch (err) {
                  ctx.toast(`保存失败：${err.message}`);
                }
              };
            }
          },
        });
      } catch (err) {
        ctx.toast(`导出失败：${err.message}`);
      }
    };

    container.querySelectorAll('[data-nb-id]').forEach((btn) => {
      btn.onclick = () => selectEntryWithGuard(btn.dataset.nbId, btn);
    });

    bindDetailEvents();
  }

  return {
    onActivate: () => {
      ctx.setBreadcrumb('错题本 / 复盘');
      fetchEntries();
    },
  };
}
