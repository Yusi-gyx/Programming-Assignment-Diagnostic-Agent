// 04 针对练习：间隔复习队列、同类练习筛选、隔离工作区代码编辑、重置确认与沙箱判题。

import { escapeHtml, formatOutputValueHtml, languageLabel } from './render.js';

export function createPracticeController(container, ctx) {
  const state = {
    langFilter: '',
    pointFilter: '', // 来自诊断/错题本「同类练习」的规范知识点键
    due: [],
    drills: [],
    activeDrill: null,
    draftCode: '',
    revealedHints: 0,
    lastCheck: null,
    checking: false,
  };

  function visibleDrills() {
    if (!state.pointFilter) return state.drills;
    const needle = state.pointFilter.toLowerCase();
    return state.drills.filter(
      (d) =>
        String(d.knowledge_point || '').toLowerCase() === needle ||
        String(d.knowledge_point_name || '').toLowerCase() === needle
    );
  }

  async function loadQueueAndDrills() {
    const qs = state.langFilter ? `?language=${encodeURIComponent(state.langFilter)}` : '';
    try {
      const [queueData, drillsData] = await Promise.all([
        ctx.apiFetch(`/api/practice/queue${qs}`),
        ctx.apiFetch(`/api/practice/drills${qs}`),
      ]);
      state.due = queueData.due || [];
      state.drills = drillsData.drills || [];
      render();
    } catch (err) {
      ctx.toast(`加载微练习失败：${err.message}`);
    }
  }

  async function startDrill({ topic = null, language = null } = {}) {
    try {
      const data = await ctx.apiFetch('/api/practice/start', {
        method: 'POST',
        body: { topic, language: language || state.langFilter || null },
      });
      state.activeDrill = data.drill;
      state.draftCode = data.drill.starter_code || '';
      state.revealedHints = 0;
      state.lastCheck = null;
      render();
    } catch (err) {
      ctx.toast(`启动练习失败：${err.message}`);
    }
  }

  async function checkActiveDrill() {
    if (!state.activeDrill || state.checking) return;
    state.checking = true;
    renderWorkspaceOnly();
    try {
      const hintLevelUsed = Math.min(5, Math.max(1, state.revealedHints + 1));
      const res = await ctx.apiFetch('/api/practice/check', {
        method: 'POST',
        body: {
          drill_id: state.activeDrill.id,
          code: state.draftCode,
          hint_level: hintLevelUsed,
        },
      });
      state.lastCheck = { ok: true, res, hintLevelUsed };
      if (res.passed_all) {
        loadQueueAndDrills();
      }
    } catch (err) {
      // 判题失败时保留学生代码草稿
      state.lastCheck = { ok: false, error: err.message };
    }
    state.checking = false;
    renderWorkspaceOnly();
  }

  function renderCheckResultHtml() {
    if (state.checking) {
      return '<div class="muted-text">正在隔离沙箱中编译并运行测试用例…</div>';
    }
    if (!state.lastCheck) return '';
    if (!state.lastCheck.ok) {
      return `<div class="notice-box err">判题失败（代码草稿已保留）：${escapeHtml(state.lastCheck.error)}</div>`;
    }
    const { res, hintLevelUsed } = state.lastCheck;
    if (!res.compiled) {
      return `
        <div class="stack-sm">
          <div class="notice-box err">编译或语法检查未通过（可查看下方提示继续修正，代码草稿已保留）</div>
          <pre class="code-block wrap">${escapeHtml(res.compile_output)}</pre>
        </div>
      `;
    }
    if (res.passed_all) {
      const backBtn = ctx.hasActiveDiagnoseSession()
        ? '<button type="button" id="pr-return-diagnose" class="btn btn-compact btn-primary">返回诊断重新检查</button>'
        : '';
      return `
        <div class="notice-box ok stack-sm">
          <strong>全部通过（${res.passed_count} / ${res.total_count}）</strong>
          <div>已按提示等级 ${hintLevelUsed} 更新掌握度并延长下次复习间隔。</div>
          ${backBtn ? `<div class="row-inline">${backBtn}</div>` : ''}
        </div>
      `;
    }
    const rows = (res.test_results || [])
      .map(
        (tc) => `
        <div class="surface-card stack-sm">
          <div class="row-inline">
            <span class="tag ${tc.passed ? 'tag-ok' : 'tag-err'}">${tc.passed ? '✓ 通过' : '✗ 未通过'}</span>
            <strong>${escapeHtml(tc.name)}</strong>
          </div>
          ${
            !tc.passed
              ? `<div class="io-compare-grid">
                  <div class="io-box"><div class="io-box-label">期望输出</div>${formatOutputValueHtml(tc.expected_output)}</div>
                  <div class="io-box"><div class="io-box-label">实际输出</div>${formatOutputValueHtml(tc.actual_output)}</div>
                </div>`
              : ''
          }
          ${tc.runtime_error ? `<div class="notice-box err">${escapeHtml(tc.runtime_error)}</div>` : ''}
        </div>`
      )
      .join('');
    return `
      <div class="stack-md">
        <div class="notice-box warn">测试通过 ${res.passed_count} / ${res.total_count}</div>
        ${rows}
      </div>
    `;
  }

  function renderWorkspaceHtml() {
    if (!state.activeDrill) {
      const list = visibleDrills();
      if (state.pointFilter && list.length === 0) {
        return `
          <div class="empty-block">
            <strong>当前知识点暂无直接匹配的微练习</strong>
            <p class="muted-text">你可以切换查看该语言或全部语言的离线微练习。</p>
            <button type="button" id="pr-browse-all" class="btn btn-primary">浏览练习</button>
          </div>
        `;
      }
      return `
        <div class="empty-block">
          <strong>选择一道题开始隔离练习</strong>
          <p class="muted-text">确认选定题目后才会在数据目录创建隔离练习文件，不会修改你的真实作业源码。</p>
          <button type="button" id="pr-empty-start" class="btn btn-primary">推荐一题</button>
        </div>
      `;
    }

    const d = state.activeDrill;
    const hints = d.hints || [];
    const hintsHtml = hints
      .slice(0, state.revealedHints)
      .map((h, i) => `<div class="notice-box"><strong>提示 ${i + 1}：</strong>${escapeHtml(h)}</div>`)
      .join('');

    return `
      <div class="surface-card stack-md">
        <div class="row-between">
          <div>
            <h2 class="section-title">${escapeHtml(d.title)}</h2>
            <div class="muted-text">${escapeHtml(languageLabel(d.language))} · ${escapeHtml(d.knowledge_point_name)} · 难度 ${escapeHtml(d.difficulty)}</div>
          </div>
          <span class="tag tag-ok">隔离练习</span>
        </div>

        <div>${escapeHtml(d.prompt)}</div>

        <div class="stack-sm">
          <label class="field-label" for="pr-code-editor">练习代码（隔离工作区，不影响原作业文件）</label>
          <textarea id="pr-code-editor" class="code-editor">${escapeHtml(state.draftCode)}</textarea>
        </div>

        <div class="row-inline">
          <button type="button" id="pr-check-btn" class="btn btn-primary" ${state.checking ? 'disabled' : ''}>${state.checking ? '判题中…' : '提交沙箱判题'}</button>
          ${
            hints.length > 0
              ? `<button type="button" id="pr-hint-btn" class="btn" ${state.revealedHints >= hints.length ? 'disabled' : ''}>查看提示（${state.revealedHints} / ${hints.length}）</button>`
              : ''
          }
          <button type="button" id="pr-reset-btn" class="btn">重置代码</button>
        </div>

        ${hintsHtml ? `<div class="stack-sm">${hintsHtml}</div>` : ''}
        <div id="pr-result-slot">${renderCheckResultHtml()}</div>
      </div>
    `;
  }

  function renderWorkspaceOnly() {
    const ws = container.querySelector('#pr-workspace');
    if (!ws) return;
    ws.innerHTML = renderWorkspaceHtml();
    bindWorkspaceEvents();
  }

  function bindWorkspaceEvents() {
    const ws = container.querySelector('#pr-workspace');
    if (!ws) return;

    const browseAll = ws.querySelector('#pr-browse-all');
    if (browseAll) {
      browseAll.onclick = () => {
        state.pointFilter = '';
        render();
      };
    }
    const emptyStart = ws.querySelector('#pr-empty-start');
    if (emptyStart) emptyStart.onclick = () => startDrill({});

    const editor = ws.querySelector('#pr-code-editor');
    if (editor) editor.oninput = () => { state.draftCode = editor.value; };

    const checkBtn = ws.querySelector('#pr-check-btn');
    if (checkBtn) checkBtn.onclick = checkActiveDrill;

    const hintBtn = ws.querySelector('#pr-hint-btn');
    if (hintBtn) {
      hintBtn.onclick = () => {
        const total = (state.activeDrill?.hints || []).length;
        if (state.revealedHints < total) {
          state.revealedHints += 1;
          renderWorkspaceOnly();
        }
      };
    }

    const resetBtn = ws.querySelector('#pr-reset-btn');
    if (resetBtn) {
      resetBtn.onclick = () => {
        ctx.openConfirmModal({
          triggerEl: resetBtn,
          title: '重置为初始代码',
          body: '这会清空当前编辑器中的修改并恢复本题初始代码，确认重置吗？',
          confirmLabel: '确认重置',
          danger: true,
          onConfirm: () => {
            state.draftCode = state.activeDrill.starter_code || '';
            state.lastCheck = null;
            renderWorkspaceOnly();
          },
        });
      };
    }

    const returnDiag = ws.querySelector('#pr-return-diagnose');
    if (returnDiag) {
      returnDiag.onclick = () => ctx.navigateTo({ tab: 'diagnose', triggerRecheck: true });
    }
  }

  function render() {
    ctx.setBreadcrumb('针对练习 / 隔离微练习');
    const drills = visibleDrills();

    const dueHtml =
      state.due.length > 0
        ? `<div class="queue-strip">` +
            `<span class="muted-text">待复习（${state.due.length}）：</span>` +
            state.due
              .slice(0, 6)
              .map(
                (item) =>
                  `<button type="button" class="queue-chip" data-due-topic="${escapeHtml(item.point)}" data-due-lang="${escapeHtml(String(item.language).toLowerCase())}">${escapeHtml(languageLabel(item.language))} · ${escapeHtml(item.name)}（${Math.round(item.effective_score * 100)}%）</button>`
              )
              .join('') +
          `</div>`
        : `<div class="muted-text queue-strip">当前没有已到期的薄弱知识点，仍可从下方离线题库任选练习。</div>`;

    const pointFilterBanner = state.pointFilter
      ? `<div class="notice-box row-between">` +
          `<span>已按同类知识点筛选（${escapeHtml(state.pointFilter)}），点击左侧题目确认开始隔离练习。</span>` +
          `<button type="button" id="pr-clear-point" class="btn btn-compact">显示全部题目</button>` +
        `</div>`
      : '';

    const listHtml =
      drills.length > 0
        ? drills
            .map(
              (d) => `
              <button type="button" class="catalog-item ${state.activeDrill?.id === d.id ? 'active' : ''}" data-drill-id="${escapeHtml(d.id)}">
                <div class="row-between">
                  <span class="tag">${escapeHtml(languageLabel(d.language))}</span>
                  <span class="muted-text">${escapeHtml(d.difficulty)}</span>
                </div>
                <span class="catalog-item-title">${escapeHtml(d.title)}</span>
                <div class="catalog-item-meta">${escapeHtml(d.knowledge_point_name)} · ${d.test_count} 个测试</div>
              </button>`
            )
            .join('')
        : '<div class="empty-block">当前筛选下没有微练习。</div>';

    container.innerHTML = `
      <div class="editorial-header">
        <div>
          <h1 class="page-title">针对练习</h1>
          <p class="page-subtitle">在隔离沙箱中巩固薄弱知识点，每道题均经过双验证。</p>
        </div>
        <div class="editorial-header-actions">
          <select id="pr-lang-select" class="select-control filter-select" aria-label="按语言筛选练习">
            <option value="" ${state.langFilter === '' ? 'selected' : ''}>全部语言</option>
            <option value="rust" ${state.langFilter === 'rust' ? 'selected' : ''}>Rust</option>
            <option value="c" ${state.langFilter === 'c' ? 'selected' : ''}>C</option>
            <option value="cpp" ${state.langFilter === 'cpp' ? 'selected' : ''}>C++</option>
            <option value="python" ${state.langFilter === 'python' ? 'selected' : ''}>Python</option>
          </select>
          <button type="button" id="pr-recommend-btn" class="btn btn-primary">推荐一题</button>
        </div>
      </div>

      ${dueHtml}
      ${pointFilterBanner}

      <div class="split-catalog">
        <div class="catalog-list">${listHtml}</div>
        <div id="pr-workspace">${renderWorkspaceHtml()}</div>
      </div>
    `;

    container.querySelector('#pr-lang-select').onchange = (e) => {
      state.langFilter = e.target.value;
      state.pointFilter = '';
      loadQueueAndDrills();
    };
    container.querySelector('#pr-recommend-btn').onclick = () => startDrill({});

    const clearPoint = container.querySelector('#pr-clear-point');
    if (clearPoint) {
      clearPoint.onclick = () => {
        state.pointFilter = '';
        render();
      };
    }

    container.querySelectorAll('[data-due-topic]').forEach((btn) => {
      btn.onclick = () => startDrill({ topic: btn.dataset.dueTopic, language: btn.dataset.dueLang });
    });
    container.querySelectorAll('[data-drill-id]').forEach((btn) => {
      btn.onclick = () => startDrill({ topic: btn.dataset.drillId });
    });

    bindWorkspaceEvents();
  }

  return {
    onActivate: (params = {}) => {
      ctx.setBreadcrumb('针对练习 / 隔离微练习');
      if (params.language !== undefined) state.langFilter = params.language;
      if (params.knowledgePoint !== undefined) {
        state.pointFilter = params.knowledgePoint;
        state.activeDrill = null;
      }
      loadQueueAndDrills();
    },
  };
}
