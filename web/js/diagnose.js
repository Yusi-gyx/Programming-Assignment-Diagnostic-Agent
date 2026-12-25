// 作业诊断模块：同页切换「新建诊断 (01)」与「当前会话 / 读懂提示 (02)」。

import { ART_START_MOUNTAINS, ART_STUDY_BOOK, ICONS } from './icons.js';
import { classifyDroppedItem } from './desktop.js';
import {
  composerPlaceholder,
  escapeHtml,
  languageLabel,
  matchContinueLearning,
  nextStepAction,
  renderHintStepperHtml,
  renderIssueReadingHtml,
  renderSimpleMarkdownHtml,
  renderStatsHtml,
  renderTestSummaryHtml,
  safeUrl,
} from './render.js';
import { SessionEventStream } from './sse.js';

export function createDiagnoseController(container, ctx) {
  const state = {
    view: 'start', // 'start' | 'session'
    // 新建表单草稿（切换单文件/项目目录保留各自路径）
    draft: {
      problem: '',
      mode: 'code', // 'code' | 'project'
      singlePath: '',
      projectPath: '',
      language: 'auto',
      hint: 1,
      entry: '',
      target: '',
      tests: '',
      effort: 'medium',
      sandbox: 'auto',
      showEvidence: false,
      nativeTests: false,
      advancedOpen: false,
    },
    submitting: false,
    startError: null,

    // 会话状态
    sessionId: null,
    stream: null,
    running: false,
    awaiting: false,
    stopping: false,
    stopError: null,
    mode: 'tutor', // 'tutor' | 'dialogue'
    title: '',
    language: 'Rust',
    hintLevel: 1,
    disclosure: 'progressive',
    effort: 'medium',
    modelProfile: null,
    problemPath: '',
    submissionPath: '',
    testsPath: null,
    sandbox: 'auto',
    nativeTests: false,
    ended: false,
    endedReason: '',
    sessionExpired: false,

    // 阶段进度与事件
    stageCurrent: null,
    stageLog: [],
    stageExpanded: false,
    latestTestSummary: null,
    currentReport: null,
    previousRounds: [],
    selectedIssueIndex: 0,
    issueListOpen: false,
    moreMenuOpen: false,
    streamingHint: null, // { prefix, text }
    dialogueMessages: [], // { role, level, text, redactions }
    notices: [],
    stats: null,
    statsOpen: false,
    composerDraft: '',
    slashActiveIdx: -1,
    unreadNotice: false,

    // 源码保存自动提醒状态
    fileWatchTimer: null,
    lastKnownMtime: null,
    fileModifiedOnDisk: false,

    // 缓存同语言课程、练习与四语言知识库状态用于「继续学习」
    cachedTopics: null,
    cachedDrills: null,
    cachedKbLanguages: null,
  };

  function stopFileWatcher() {
    if (state.fileWatchTimer) {
      clearInterval(state.fileWatchTimer);
      state.fileWatchTimer = null;
    }
  }

  async function refreshKnownFileMtime() {
    if (!state.sessionId) return;
    try {
      const res = await ctx.apiFetch(
        `/api/sessions/${encodeURIComponent(state.sessionId)}/file-mtime`
      );
      if (typeof res?.mtime_ms === 'number') {
        state.lastKnownMtime = res.mtime_ms;
      }
      state.fileModifiedOnDisk = false;
    } catch {
      // 忽略临时读取错误
    }
  }

  function startFileWatcher() {
    stopFileWatcher();
    state.lastKnownMtime = null;
    state.fileModifiedOnDisk = false;
    refreshKnownFileMtime();
    state.fileWatchTimer = setInterval(async () => {
      if (
        !state.sessionId ||
        state.ended ||
        !state.running ||
        !state.awaiting ||
        document.hidden ||
        state.fileModifiedOnDisk
      ) {
        return;
      }
      try {
        const res = await ctx.apiFetch(
          `/api/sessions/${encodeURIComponent(state.sessionId)}/file-mtime`
        );
        const mtime = typeof res?.mtime_ms === 'number' ? res.mtime_ms : null;
        if (mtime === null) return;
        if (state.lastKnownMtime === null) {
          state.lastKnownMtime = mtime;
          return;
        }
        if (mtime > state.lastKnownMtime) {
          state.lastKnownMtime = mtime;
          state.fileModifiedOnDisk = true;
          ctx.announce('检测到作业源码已保存修改，可点击重新诊断。');
          if (state.view === 'session') renderSessionView();
        }
      } catch {
        // 不干扰主诊断流程
      }
    }, 2000);
  }

  function handleDroppedItems(items) {
    if (state.view !== 'start') return;
    let updated = false;
    for (const item of items) {
      const classified = classifyDroppedItem(item);
      if (!classified) continue;
      if (classified.role === 'problem') {
        state.draft.problem = classified.path;
        updated = true;
      } else if (classified.role === 'tests') {
        state.draft.tests = classified.path;
        state.draft.advancedOpen = true;
        updated = true;
      } else if (classified.role === 'project') {
        state.draft.mode = 'project';
        state.draft.projectPath = classified.path;
        updated = true;
      } else if (classified.role === 'code') {
        state.draft.mode = 'code';
        state.draft.singlePath = classified.path;
        updated = true;
      }
    }
    if (updated) {
      state.startError = null;
      ctx.toast('已填入拖放的文件路径');
      renderStartView();
    }
  }

  if (typeof ctx.subscribeFileDrop === 'function') {
    ctx.subscribeFileDrop(handleDroppedItems).catch(() => {});
  }

  function isActiveSession() {
    return Boolean(state.sessionId && !state.ended);
  }

  function updateBreadcrumb() {
    ctx.setBreadcrumb(
      state.view === 'session' ? '作业诊断 / 当前会话' : '作业诊断 / 新建'
    );
  }

  function updateBgBadge() {
    if (state.running && !state.awaiting && state.stageCurrent) {
      ctx.setBackgroundStage(state.stageCurrent.label);
    } else {
      ctx.setBackgroundStage('');
    }
  }

  async function ensureCatalogCache() {
    if (state.cachedTopics && state.cachedDrills && state.cachedKbLanguages !== null) {
      return;
    }
    try {
      const [topicsRes, drillsRes, kbRes] = await Promise.all([
        ctx.apiFetch('/api/learn/topics'),
        ctx.apiFetch('/api/practice/drills'),
        ctx.apiFetch('/api/kb/status'),
      ]);
      state.cachedTopics = topicsRes.topics || [];
      state.cachedDrills = drillsRes.drills || [];
      const langMap = {};
      (kbRes.languages || []).forEach((item) => {
        langMap[String(item.language || '').toLowerCase()] = Boolean(item.synced);
      });
      if (Object.keys(langMap).length === 0) {
        langMap.rust = Boolean(kbRes.synced);
      }
      state.cachedKbLanguages = langMap;
      if (state.view === 'session') render();
    } catch {
      // 不影响核心诊断渲染
    }
  }

  function getFlattenedIssues(report) {
    if (!report) return [];
    const list = [];
    (report.compile_entries || []).forEach((entry, idx) => {
      list.push({ kind: 'compile', index: idx, entry });
    });
    (report.test_entries || []).forEach((entry, idx) => {
      list.push({ kind: 'test', index: idx, entry });
    });
    return list;
  }

  function levelSafeIssueTitle(item, idx, level, disclosure) {
    const full = disclosure === 'full_evidence';
    if (item.kind === 'compile') {
      if (!full && level <= 1) return `编译错误 ${idx + 1}`;
      if (!full && level === 2) return item.entry.location || `编译错误 ${idx + 1}`;
      const kp = (item.entry.knowledge_points || []).join('、');
      return kp ? `${item.entry.code ? `${item.entry.code} · ` : ''}${kp}` : item.entry.location || `编译错误 ${idx + 1}`;
    }
    if (!full && level <= 1) return `测试未通过 ${idx + 1}`;
    return item.entry.name || `逻辑错误 ${idx + 1}`;
  }

  // ==================== 01 新建诊断渲染 ====================
  function renderAdvancedSummaryBadges() {
    const badges = [];
    if (state.draft.tests.trim()) badges.push('<span class="tag">含外部测试</span>');
    if (state.draft.nativeTests) badges.push('<span class="tag">含原生测试</span>');
    if (state.draft.effort !== 'medium') badges.push(`<span class="tag">深度 ${escapeHtml(state.draft.effort)}</span>`);
    if (state.draft.sandbox === 'off') badges.push('<span class="tag tag-warn">沙箱已关闭</span>');
    if (state.draft.sandbox === 'required') badges.push('<span class="tag">强制沙箱</span>');
    if (state.draft.showEvidence) badges.push('<span class="tag tag-warn">完整证据已开启</span>');
    return badges.join('');
  }

  function renderStartView() {
    updateBreadcrumb();
    const d = state.draft;
    const currentCodePath = d.mode === 'project' ? d.projectPath : d.singlePath;
    const showProjectFields = d.mode === 'project';
    const showPythonEntry = showProjectFields && (d.language === 'auto' || d.language === 'python');
    const showBuildTarget = showProjectFields && (d.language === 'auto' || d.language === 'rust' || d.language === 'c' || d.language === 'cpp');

    const errorHtml = state.startError
      ? `<div class="notice-box err start-error-banner" role="alert">` +
          `<div><strong>无法启动诊断</strong><div>${escapeHtml(state.startError.message)}</div></div>` +
          (state.startError.linkDoctor
            ? `<button type="button" class="btn btn-compact" id="err-goto-doctor">查看环境检查</button>`
            : '') +
        `</div>`
      : '';

    const shieldHtml = d.showEvidence
      ? `<span class="shield-note warn-mode">${ICONS.alert}<span>已开启完整证据（将提前显示原始报错与测试输出）</span></span>`
      : d.sandbox === 'off'
        ? `<span class="shield-note warn-mode">${ICONS.alert}<span>逐级提示已开启 · 沙箱已关闭</span></span>`
        : `<span class="shield-note">${ICONS.shield}<span>逐级提示已开启</span></span>`;

    container.innerHTML = `
      <div class="start-shell">
        <div class="start-header">
          <div class="start-header-copy">
            <h1 class="page-title">新建诊断</h1>
            <p class="page-subtitle">选择运行 PADA 的电脑上的题目和代码。</p>
          </div>
          <div class="start-illustration">${ART_START_MOUNTAINS}</div>
        </div>

        ${errorHtml}

        <form id="start-diagnose-form" class="start-form" novalidate>
          <div class="field-group">
            <label class="field-label" for="start-problem">题目文件</label>
            <div class="path-box" id="box-problem">
              <span class="path-box-icon" aria-hidden="true">${ICONS.file}</span>
              <input id="start-problem" class="path-input" name="problem" value="${escapeHtml(d.problem)}" placeholder="homework/problem.md" autocomplete="off">
              <button type="button" class="btn browse-inline-btn" data-browse="problem">浏览</button>
            </div>
            <div id="err-problem" class="field-error-text hidden"></div>
          </div>

          <div class="field-group">
            <div class="field-label-row">
              <label class="field-label" for="start-submission">作业代码</label>
              <div class="segmented" role="group" aria-label="作业代码类型">
                <button type="button" class="segmented-btn ${d.mode === 'code' ? 'active' : ''}" data-mode="code" aria-pressed="${d.mode === 'code'}">单文件</button>
                <button type="button" class="segmented-btn ${d.mode === 'project' ? 'active' : ''}" data-mode="project" aria-pressed="${d.mode === 'project'}">项目目录</button>
              </div>
            </div>
            <div class="path-box" id="box-submission">
              <span class="path-box-icon" aria-hidden="true">${d.mode === 'project' ? ICONS.folder : ICONS.file}</span>
              <input id="start-submission" class="path-input" name="submission" value="${escapeHtml(currentCodePath)}" placeholder="${d.mode === 'project' ? 'homework/project_dir' : 'homework/main.rs'}" autocomplete="off">
              <button type="button" class="btn browse-inline-btn" data-browse="submission">浏览</button>
            </div>
            <div id="err-submission" class="field-error-text hidden"></div>
          </div>

          ${
            showProjectFields
              ? `<div class="project-extra-box">
                  ${
                    showPythonEntry
                      ? `<div class="field-group">
                          <label class="field-label" for="start-entry">Python 入口文件（Python 项目必填）</label>
                          <input id="start-entry" class="input-control mono" value="${escapeHtml(d.entry)}" placeholder="main.py">
                        </div>`
                      : ''
                  }
                  ${
                    showBuildTarget
                      ? `<div class="field-group">
                          <label class="field-label" for="start-target">Cargo / CMake 目标名（多目标时指定）</label>
                          <input id="start-target" class="input-control mono" value="${escapeHtml(d.target)}" placeholder="可选">
                        </div>`
                      : ''
                  }
                </div>`
              : ''
          }

          <div class="two-col-row">
            <div class="field-group">
              <label class="field-label" for="start-language">语言</label>
              <select id="start-language" class="select-control" name="language">
                <option value="auto" ${d.language === 'auto' ? 'selected' : ''}>自动识别</option>
                <option value="rust" ${d.language === 'rust' ? 'selected' : ''}>Rust</option>
                <option value="c" ${d.language === 'c' ? 'selected' : ''}>C</option>
                <option value="cpp" ${d.language === 'cpp' ? 'selected' : ''}>C++</option>
                <option value="python" ${d.language === 'python' ? 'selected' : ''}>Python</option>
              </select>
            </div>
            <div class="field-group">
              <label class="field-label" for="start-hint">初始提示</label>
              <select id="start-hint" class="select-control" name="hint">
                <option value="1" ${d.hint === 1 ? 'selected' : ''}>1 · 错误类别</option>
                <option value="2" ${d.hint === 2 ? 'selected' : ''}>2 · 错误位置</option>
                <option value="3" ${d.hint === 3 ? 'selected' : ''}>3 · 相关知识点</option>
                <option value="4" ${d.hint === 4 ? 'selected' : ''}>4 · 修改方向</option>
                <option value="5" ${d.hint === 5 ? 'selected' : ''}>5 · 参考方案</option>
              </select>
              ${d.hint === 5 ? '<div class="hint-level-note">将显示参考步骤和关键片段</div>' : ''}
            </div>
          </div>

          <details id="start-advanced" class="advanced-disclosure" ${d.advancedOpen ? 'open' : ''}>
            <summary class="advanced-summary">
              <span>测试与高级选项</span>
              <span class="advanced-summary-meta" id="advanced-summary-badges">${renderAdvancedSummaryBadges()}</span>
              <span class="advanced-chevron" aria-hidden="true">${ICONS.chevronRight}</span>
            </summary>
            <div class="advanced-body">
              <div class="field-group">
                <label class="field-label" for="start-tests">外部测试用例 JSON（可选）</label>
                <div class="path-box">
                  <span class="path-box-icon" aria-hidden="true">${ICONS.file}</span>
                  <input id="start-tests" class="path-input" value="${escapeHtml(d.tests)}" placeholder="tests.json（留空则仅编译或跑原生测试）" autocomplete="off">
                  <button type="button" class="btn browse-inline-btn" data-browse="tests">浏览</button>
                </div>
              </div>
              <div class="two-col-row">
                <div class="field-group">
                  <label class="field-label" for="start-effort">思考深度</label>
                  <select id="start-effort" class="select-control">
                    ${['auto', 'low', 'medium', 'high', 'xhigh', 'max']
                      .map((m) => `<option value="${m}" ${d.effort === m ? 'selected' : ''}>${m}</option>`)
                      .join('')}
                  </select>
                </div>
                <div class="field-group">
                  <label class="field-label" for="start-sandbox">沙箱保护</label>
                  <select id="start-sandbox" class="select-control">
                    <option value="auto" ${d.sandbox === 'auto' ? 'selected' : ''}>自动（优先隔离，不可用时降级资源限制）</option>
                    <option value="required" ${d.sandbox === 'required' ? 'selected' : ''}>强制隔离（不可用时拒绝运行）</option>
                    <option value="off" ${d.sandbox === 'off' ? 'selected' : ''}>关闭文件与网络隔离</option>
                  </select>
                </div>
              </div>
              <label class="checkbox-item">
                <input type="checkbox" id="start-native-tests" ${d.nativeTests ? 'checked' : ''}>
                <span>运行项目原生测试（cargo test / CTest / pytest）</span>
              </label>
              <label class="checkbox-item">
                <input type="checkbox" id="start-show-evidence" ${d.showEvidence ? 'checked' : ''}>
                <span>开启完整证据（提前显示编译器原文和测试输出，关闭默认逐级隐藏）</span>
              </label>
            </div>
          </details>

          <div class="start-footer">
            <div id="start-shield-slot">${shieldHtml}</div>
            <button type="submit" id="start-submit-btn" class="btn btn-primary" ${state.submitting ? 'disabled' : ''}>
              ${state.submitting ? '正在启动诊断…' : '开始诊断 →'}
            </button>
          </div>
        </form>
      </div>
    `;

    bindStartEvents();
  }

  function bindStartEvents() {
    const form = container.querySelector('#start-diagnose-form');
    if (!form) return;

    const probInput = container.querySelector('#start-problem');
    const subInput = container.querySelector('#start-submission');
    probInput.oninput = () => {
      state.draft.problem = probInput.value;
      clearFieldError('problem');
    };
    subInput.oninput = () => {
      if (state.draft.mode === 'project') state.draft.projectPath = subInput.value;
      else state.draft.singlePath = subInput.value;
      clearFieldError('submission');
    };

    container.querySelectorAll('[data-mode]').forEach((btn) => {
      btn.onclick = () => {
        if (state.draft.mode === btn.dataset.mode) return;
        state.draft.mode = btn.dataset.mode;
        renderStartView();
      };
    });

    const entryEl = container.querySelector('#start-entry');
    if (entryEl) entryEl.oninput = () => { state.draft.entry = entryEl.value; };
    const targetEl = container.querySelector('#start-target');
    if (targetEl) targetEl.oninput = () => { state.draft.target = targetEl.value; };

    container.querySelector('#start-language').onchange = (e) => {
      state.draft.language = e.target.value;
      if (state.draft.mode === 'project') renderStartView();
    };
    container.querySelector('#start-hint').onchange = (e) => {
      state.draft.hint = Number(e.target.value);
      renderStartView();
    };
    container.querySelector('#start-advanced').ontoggle = (e) => {
      state.draft.advancedOpen = e.target.open;
    };
    container.querySelector('#start-tests').oninput = (e) => {
      state.draft.tests = e.target.value;
      refreshAdvancedSummary();
    };
    container.querySelector('#start-effort').onchange = (e) => {
      state.draft.effort = e.target.value;
      refreshAdvancedSummary();
    };
    container.querySelector('#start-sandbox').onchange = (e) => {
      state.draft.sandbox = e.target.value;
      refreshAdvancedSummary();
    };
    container.querySelector('#start-native-tests').onchange = (e) => {
      state.draft.nativeTests = e.target.checked;
      refreshAdvancedSummary();
    };
    container.querySelector('#start-show-evidence').onchange = (e) => {
      state.draft.showEvidence = e.target.checked;
      refreshAdvancedSummary();
    };

    container.querySelectorAll('[data-browse]').forEach((btn) => {
      btn.onclick = () => {
        const which = btn.dataset.browse;
        const allowDir = which === 'submission';
        const pickMode = which === 'submission' && state.draft.mode === 'project' ? 'dir' : 'file';
        const title =
          which === 'problem'
            ? '选择题目文件（.md / .txt）'
            : which === 'tests'
              ? '选择外部测试用例 JSON'
              : pickMode === 'dir'
                ? '选择作业项目目录'
                : '选择作业源码文件';
        ctx.openPathBrowser({
          triggerEl: btn,
          allowDirectory: allowDir,
          pickMode,
          title,
          onSelect: ({ path, kind }) => {
            if (which === 'problem') {
              state.draft.problem = path;
            } else if (which === 'tests') {
              state.draft.tests = path;
              state.draft.advancedOpen = true;
            } else if (which === 'submission') {
              if (kind === 'dir') {
                state.draft.mode = 'project';
                state.draft.projectPath = path;
              } else {
                state.draft.mode = 'code';
                state.draft.singlePath = path;
              }
            }
            renderStartView();
          },
        });
      };
    });

    const docBtn = container.querySelector('#err-goto-doctor');
    if (docBtn) {
      docBtn.onclick = () => ctx.navigateTo({ tab: 'history', subtab: 'doctor' });
    }

    form.onsubmit = async (e) => {
      e.preventDefault();
      if (state.submitting) return;
      state.startError = null;
      const problem = state.draft.problem.trim();
      const submission = (state.draft.mode === 'project' ? state.draft.projectPath : state.draft.singlePath).trim();
      let firstInvalid = null;
      if (!problem) {
        setFieldError('problem', '请填写或浏览选择题目文件（.md 或 .txt）。');
        firstInvalid = firstInvalid || probInput;
      }
      if (!submission) {
        setFieldError(
          'submission',
          state.draft.mode === 'project' ? '请填写或浏览选择项目目录。' : '请填写或浏览选择作业源码文件。'
        );
        firstInvalid = firstInvalid || subInput;
      }
      if (firstInvalid) {
        firstInvalid.focus();
        return;
      }

      state.submitting = true;
      renderStartView();
      try {
        const payload = {
          problem,
          code: state.draft.mode === 'code' ? submission : null,
          project: state.draft.mode === 'project' ? submission : null,
          language: state.draft.language,
          entry: state.draft.mode === 'project' && state.draft.entry.trim() ? state.draft.entry.trim() : null,
          target: state.draft.mode === 'project' && state.draft.target.trim() ? state.draft.target.trim() : null,
          tests: state.draft.tests.trim() || null,
          hint: state.draft.hint,
          effort: state.draft.effort,
          sandbox: state.draft.sandbox,
          show_evidence: state.draft.showEvidence,
          native_tests: state.draft.nativeTests,
        };
        const summary = await ctx.apiFetch('/api/sessions', { method: 'POST', body: payload });
        state.submitting = false;
        attachSession(summary);
      } catch (err) {
        state.submitting = false;
        const msg = err.message || '启动诊断失败';
        const isToolchain = /找不到|未安装|rustc|clang|gcc|cmake|python3|工具链/i.test(msg);
        const isCmakeAmbig = /CMake|请使用 --language|指定语言/i.test(msg);
        const isEntryAmbig = /--entry|入口/i.test(msg);
        if (isEntryAmbig) state.draft.mode = 'project';
        state.startError = {
          message: isCmakeAmbig
            ? `这个项目需要明确指定语言，请在下方「语言」中选择 C 或 C++。（${msg}）`
            : msg,
          linkDoctor: isToolchain,
        };
        renderStartView();
        if (isCmakeAmbig) container.querySelector('#start-language')?.focus();
        else if (isEntryAmbig) container.querySelector('#start-entry')?.focus();
      }
    };
  }

  function refreshAdvancedSummary() {
    const badges = container.querySelector('#advanced-summary-badges');
    if (badges) badges.innerHTML = renderAdvancedSummaryBadges();
    const shieldSlot = container.querySelector('#start-shield-slot');
    if (shieldSlot) {
      const d = state.draft;
      shieldSlot.innerHTML = d.showEvidence
        ? `<span class="shield-note warn-mode">${ICONS.alert}<span>已开启完整证据（将提前显示原始报错与测试输出）</span></span>`
        : d.sandbox === 'off'
          ? `<span class="shield-note warn-mode">${ICONS.alert}<span>逐级提示已开启 · 沙箱已关闭</span></span>`
          : `<span class="shield-note">${ICONS.shield}<span>逐级提示已开启</span></span>`;
    }
  }

  function setFieldError(key, msg) {
    const box = container.querySelector(`#box-${key}`);
    const err = container.querySelector(`#err-${key}`);
    if (box) box.classList.add('input-error');
    if (err) {
      err.textContent = msg;
      err.classList.remove('hidden');
    }
  }

  function clearFieldError(key) {
    const box = container.querySelector(`#box-${key}`);
    const err = container.querySelector(`#err-${key}`);
    if (box) box.classList.remove('input-error');
    if (err) {
      err.textContent = '';
      err.classList.add('hidden');
    }
  }

  // ==================== 02 当前会话（读懂提示） ====================
  function attachSession(summary) {
    if (state.stream) state.stream.stop();
    state.view = 'session';
    state.sessionId = summary.id;
    state.running = true;
    state.awaiting = false;
    state.stopping = false;
    state.stopError = null;
    state.mode = summary.input_mode || 'tutor';
    state.title = summary.title || '诊断会话';
    state.language = summary.language || 'Rust';
    state.hintLevel = summary.hint_level || 1;
    state.disclosure = summary.disclosure || 'progressive';
    state.effort = summary.effort || 'medium';
    state.modelProfile = summary.model_profile || null;
    state.ended = false;
    state.endedReason = '';
    state.sessionExpired = false;
    state.stageCurrent = { stage: 1, total: 5, label: '正在启动会话', detail: '连接事件流…' };
    state.stageLog = [];
    state.latestTestSummary = null;
    state.currentReport = null;
    state.previousRounds = [];
    state.selectedIssueIndex = 0;
    state.issueListOpen = false;
    state.moreMenuOpen = false;
    state.streamingHint = null;
    state.dialogueMessages = [];
    state.notices = [];
    state.stats = null;
    state.unreadNotice = false;

    ensureCatalogCache();
    startFileWatcher();
    render();

    state.stream = new SessionEventStream(summary.id, {
      onOpen: () => ctx.setServiceStatus('online', '本地服务'),
      onReconnecting: () => ctx.setServiceStatus('reconnecting', '正在重连'),
      onExpired: () => {
        ctx.setServiceStatus('online', '本地服务');
        state.running = false;
        state.awaiting = false;
        state.ended = true;
        state.sessionExpired = true;
        state.endedReason = '会话连接已失效或已被清理，可前往「历史与环境」查看只读回放。';
        updateBgBadge();
        render();
      },
      onEvent: handleSseEvent,
      onClose: () => {
        state.running = false;
        state.awaiting = false;
        updateBgBadge();
        render();
      },
      onError: () => {
        // 顶部状态栏已明确切为「正在重连」，避免打断阅读
      },
    });
    state.stream.start();
  }

  function handleSseEvent(frame) {
    const payload = frame.data?.event || frame.data;
    if (!payload || !payload.type) return;

    const scrolledUp = window.scrollY > 120;

    switch (payload.type) {
      case 'session_started':
        state.title = payload.title || state.title;
        state.language = payload.language || state.language;
        state.hintLevel = payload.hint_level || 1;
        state.disclosure = payload.disclosure || 'progressive';
        state.effort = payload.effort || 'medium';
        state.modelProfile = payload.model_profile || null;
        state.problemPath = payload.problem_path || '';
        state.submissionPath = payload.submission_path || '';
        state.testsPath = payload.tests_path || null;
        state.sandbox = payload.sandbox || 'auto';
        state.nativeTests = Boolean(payload.native_tests);
        break;

      case 'stage_progress':
        state.stageCurrent = {
          stage: payload.stage,
          total: payload.total,
          label: payload.label,
          detail: payload.detail || '',
        };
        state.stageLog.push(state.stageCurrent);
        if (state.stageLog.length > 20) state.stageLog.shift();
        ctx.announce(`${payload.label}，第 ${payload.stage} 步，共 ${payload.total} 步`);
        updateBgBadge();
        break;

      case 'test_run_summary':
        state.latestTestSummary = payload;
        break;

      case 'hint_stream_start':
        state.streamingHint = {
          prefix: payload.prefix || '',
          text: '',
        };
        break;

      case 'hint_stream_delta':
        if (state.streamingHint) {
          state.streamingHint.text += payload.chunk || '';
          const liveEl = container.querySelector('#live-hint-stream');
          if (liveEl) {
            liveEl.textContent = state.streamingHint.prefix + state.streamingHint.text;
            return;
          }
        }
        break;

      case 'hint_stream_end':
        state.streamingHint = null;
        break;

      case 'diagnostic_report_ready': {
        state.streamingHint = null;
        const switchedBackToProgressive =
          state.disclosure === 'full_evidence' && payload.disclosure === 'progressive';
        if (switchedBackToProgressive) {
          // 恢复逐级提示时清除上一模式未裁剪的缓存摘要与历史轮次
          state.previousRounds = [];
          state.latestTestSummary = null;
        } else if (state.currentReport && payload.changes_text) {
          state.previousRounds.unshift({
            hintLevel: state.currentReport.hint_level,
            issueCount:
              (state.currentReport.compile_entries?.length || 0) +
              (state.currentReport.test_entries?.length || 0),
            summary: state.currentReport.is_empty ? '未发现问题' : '上一轮诊断',
          });
          if (state.previousRounds.length > 8) state.previousRounds.pop();
        }
        state.hintLevel = payload.hint_level || state.hintLevel;
        state.disclosure = payload.disclosure || state.disclosure;
        state.currentReport = payload;
        refreshKnownFileMtime();
        const totalIssues = getFlattenedIssues(payload).length;
        if (state.selectedIssueIndex >= totalIssues) {
          state.selectedIssueIndex = 0;
        }
        if (scrolledUp) state.unreadNotice = true;
        ctx.announce(
          payload.is_empty
            ? '诊断完成，未发现问题。'
            : `诊断报告已更新，当前第 ${state.hintLevel} 级提示，共 ${totalIssues} 条问题。`
        );
        break;
      }

      case 'dialogue_started':
        state.dialogueMessages.push({
          role: 'user',
          level: payload.level,
          text: payload.question || '',
        });
        state.dialogueMessages.push({
          role: 'assistant',
          level: payload.level,
          text: '',
          redactions: 0,
        });
        break;

      case 'dialogue_delta': {
        const last = state.dialogueMessages[state.dialogueMessages.length - 1];
        if (last && last.role === 'assistant') {
          last.text += payload.chunk || '';
          const liveNode = container.querySelector('#live-dialogue-body');
          if (liveNode) {
            liveNode.textContent = last.text;
            return;
          }
        }
        break;
      }

      case 'dialogue_finished': {
        const last = state.dialogueMessages[state.dialogueMessages.length - 1];
        if (last && last.role === 'assistant') {
          last.redactions = payload.redactions || 0;
        }
        ctx.announce('导师回复已完成。');
        break;
      }

      case 'notice':
        if (payload.level === 'warning' || payload.level === 'error' || /取消|停止|预算|模型|未配置|已保存|边界测试/.test(payload.message || '')) {
          state.notices.push({ level: payload.level || 'info', message: payload.message || '' });
          if (state.notices.length > 4) state.notices.shift();
        }
        if (/取消|停止/.test(payload.message || '')) {
          state.stopping = false;
        }
        break;

      case 'stats_updated':
        state.stats = payload;
        break;

      case 'awaiting_input':
        state.running = true;
        state.awaiting = true;
        state.stopping = false;
        state.stopError = null;
        state.stageCurrent = null;
        state.mode = payload.mode || 'tutor';
        state.hintLevel = payload.hint_level || state.hintLevel;
        state.disclosure = payload.disclosure || state.disclosure;
        state.effort = payload.effort || state.effort;
        state.modelProfile = payload.model_profile || null;
        state.language = payload.language || state.language;
        updateBgBadge();
        break;

      case 'session_ended':
        stopFileWatcher();
        state.running = false;
        state.awaiting = false;
        state.stopping = false;
        state.stageCurrent = null;
        state.ended = true;
        state.endedReason = payload.reason || '会话已结束';
        updateBgBadge();
        ctx.announce(`会话已结束：${state.endedReason}`);
        break;
    }

    if (state.view === 'session') {
      renderSessionView();
    }
  }

  function renderContinueLearningRail(currentIssue) {
    const showConcept = state.disclosure === 'full_evidence' || state.hintLevel >= 3;
    const rawLang = String(state.language || 'rust').toLowerCase();
    const langKey = rawLang === 'c++' ? 'cpp' : rawLang;
    const langDisplay = languageLabel(state.language);
    const entry = currentIssue?.entry;

    const kpKeys = showConcept && entry ? entry.knowledge_point_keys || [] : [];
    const kpNames = showConcept && entry ? entry.knowledge_points || [] : [];
    const errorCode = showConcept && entry ? entry.code || null : null;
    const refs = showConcept && entry ? entry.references || [] : [];

    const hasKnowledge = kpKeys.length > 0 || kpNames.length > 0 || refs.length > 0;
    let studyCardHtml = '';

    if (showConcept && hasKnowledge) {
      const { matchedLessons, matchedDrills } = matchContinueLearning({
        language: state.language,
        knowledgePointKeys: kpKeys,
        knowledgePoints: kpNames,
        errorCode,
        topics: state.cachedTopics || [],
        drills: state.cachedDrills || [],
      });

      const lessonRows = matchedLessons
        .slice(0, 2)
        .map(
          (l) =>
            `<button type="button" class="rail-link-row goto-lesson-btn" data-lesson="${escapeHtml(l.id)}">` +
              `<span>${escapeHtml(l.title)}</span>` +
              `<span aria-hidden="true">${ICONS.chevronRight}</span>` +
            `</button>`
        )
        .join('');

      const drillRow =
        matchedDrills.length > 0
          ? `<button type="button" class="rail-link-row goto-drill-btn" data-lang="${escapeHtml(String(state.language).toLowerCase())}" data-point="${escapeHtml(kpKeys[0] || '')}">` +
              `<span>同类微练习（${matchedDrills.length} 题）</span>` +
              `<span aria-hidden="true">${ICONS.chevronRight}</span>` +
            `</button>`
          : '';

      const refRows = refs
        .map(
          (r) =>
            `<details class="rail-ref-details">` +
              `<summary class="rail-ref-summary">` +
                `<span>${escapeHtml(r.source_name || r.section)} ↗</span>` +
                `<span aria-hidden="true">${ICONS.chevronRight}</span>` +
              `</summary>` +
              `<div class="rail-ref-meta">` +
                `<div><strong>章节：</strong>${escapeHtml(r.section)}</div>` +
                `<div><strong>来源与版本：</strong>${escapeHtml(r.source_name)} · ${escapeHtml(r.version)}</div>` +
                `<div><strong>推荐原因：</strong>${escapeHtml(r.reason)}</div>` +
                `<a href="${safeUrl(r.url)}" target="_blank" rel="noopener noreferrer">打开官方文档 ↗</a>` +
              `</div>` +
            `</details>`
        )
        .join('');

      const langKbSynced = state.cachedKbLanguages ? state.cachedKbLanguages[langKey] : null;
      const kbUnsyncedRow =
        refs.length === 0 && langKbSynced === false
          ? `<button type="button" class="rail-link-row goto-kb-btn" data-kb-lang="${escapeHtml(langKey)}">` +
              `<span>同步 ${escapeHtml(langDisplay)} 官方知识库</span>` +
              `<span aria-hidden="true">${ICONS.chevronRight}</span>` +
            `</button>`
          : '';

      if (lessonRows || drillRow || refRows || kbUnsyncedRow) {
        studyCardHtml =
          `<div class="rail-card">` +
            `<div class="rail-card-head">${ICONS.book}<span>继续学习</span></div>` +
            `<div class="rail-art">${ART_STUDY_BOOK}</div>` +
            `<div class="rail-link-list">${lessonRows}${drillRow}${refRows}${kbUnsyncedRow}</div>` +
          `</div>`;
      }
    }

    const telemetryHtml =
      `<details id="telemetry-details" class="telemetry-details" ${state.statsOpen ? 'open' : ''}>` +
        `<summary class="telemetry-summary">` +
          `<span class="telemetry-summary-left">${ICONS.chart}<span>用量与耗时</span></span>` +
          `<span aria-hidden="true">${ICONS.chevronRight}</span>` +
        `</summary>` +
        `<div class="telemetry-body">${renderStatsHtml(state.stats)}</div>` +
      `</details>`;

    return `<aside class="session-rail" aria-label="补充资料与统计">${studyCardHtml}${telemetryHtml}</aside>`;
  }

  function renderSessionView() {
    updateBreadcrumb();
    const report = state.currentReport;
    const issues = getFlattenedIssues(report);
    const currentIssue = issues[state.selectedIssueIndex] || null;
    const busy = state.running && !state.awaiting;
    const canOperate = state.running && state.awaiting && !state.ended;
    const inTutor = canOperate && state.mode === 'tutor';

    // 顶部操作栏
    const fullEvidencePill =
      state.disclosure === 'full_evidence'
        ? `<button type="button" id="restore-progressive-btn" class="evidence-active-pill" ${!inTutor ? 'disabled' : ''}>完整证据 · 恢复逐级</button>`
        : '';

    const moreMenuHtml = state.moreMenuOpen
      ? `<div class="dropdown-menu" role="menu" aria-label="更多会话操作">` +
          `<div class="muted-text dropdown-item">切换提示等级</div>` +
          `<div class="dropdown-level-row">${[1, 2, 3, 4, 5]
            .map(
              (lvl) =>
                `<button type="button" class="level-jump-btn ${lvl === state.hintLevel ? 'active' : ''}" data-jump-level="${lvl}" ${!inTutor ? 'disabled' : ''}>${lvl}</button>`
            )
            .join('')}</div>` +
          `<hr class="dropdown-sep">` +
          (state.disclosure === 'progressive'
            ? `<button type="button" class="dropdown-item" data-menu-action="evidence-on" ${!inTutor ? 'disabled' : ''}>显示完整证据</button>`
            : `<button type="button" class="dropdown-item" data-menu-action="evidence-off" ${!inTutor ? 'disabled' : ''}>恢复逐级提示</button>`) +
          `<button type="button" class="dropdown-item" data-menu-action="case" ${!inTutor ? 'disabled' : ''}>生成边界测试</button>` +
          `<button type="button" class="dropdown-item" data-menu-action="understood" ${!inTutor ? 'disabled' : ''}>标记已理解</button>` +
          `<button type="button" class="dropdown-item" data-menu-action="notyet" ${!inTutor ? 'disabled' : ''}>标记还不会</button>` +
          `<button type="button" class="dropdown-item" data-menu-action="export-report" ${!report ? 'disabled' : ''}>查看 / 导出报告</button>` +
          `<hr class="dropdown-sep">` +
          `<button type="button" class="dropdown-item" data-menu-action="new-session">新建另一份作业</button>` +
          `<button type="button" class="dropdown-item danger" data-menu-action="end-session" ${state.ended ? 'disabled' : ''}>结束当前会话</button>` +
        `</div>`
      : '';

    // 阶段执行条
    const stageBarHtml = busy
      ? `<div class="stage-bar" role="status">` +
          `<div class="stage-bar-main">` +
            `<span class="stage-pulse" aria-hidden="true"></span>` +
            `<strong>${escapeHtml(state.stageCurrent?.label || '正在执行')}</strong>` +
            (state.stageCurrent
              ? `<span class="muted-text">· 第 ${state.stageCurrent.stage} / ${state.stageCurrent.total} 步</span>`
              : '') +
            (state.stageLog.length > 0
              ? `<button type="button" id="toggle-stage-log" class="text-link-btn">${state.stageExpanded ? '收起详情' : '查看详情'}</button>`
              : '') +
          `</div>` +
          `<div class="row-inline">` +
            (state.stopError
              ? `<span class="field-error-text">${escapeHtml(state.stopError)}</span>`
              : '') +
            `<button type="button" id="stop-task-btn" class="btn btn-compact btn-danger" ${state.stopping ? 'disabled' : ''}>${ICONS.stop}<span>${state.stopping ? '正在停止…' : state.stopError ? '重试停止' : '停止本次任务'}</span></button>` +
          `</div>` +
          (state.stageExpanded
            ? `<div class="stage-details-list">${state.stageLog
                .map((s) => `<div>[${s.stage}/${s.total}] ${escapeHtml(s.label)} ${escapeHtml(s.detail)}</div>`)
                .join('')}</div>`
            : '') +
        `</div>`
      : '';

    // 多问题切换条
    const issueSwitcherHtml =
      issues.length > 1
        ? `<div class="issue-switcher">` +
            `<span class="issue-switcher-count">问题 ${state.selectedIssueIndex + 1} / ${issues.length}</span>` +
            `<button type="button" class="btn btn-compact" id="issue-prev-btn" ${state.selectedIssueIndex === 0 ? 'disabled' : ''}>上一条</button>` +
            `<button type="button" class="btn btn-compact" id="issue-next-btn" ${state.selectedIssueIndex >= issues.length - 1 ? 'disabled' : ''}>下一条</button>` +
            `<button type="button" class="text-link-btn" id="issue-list-toggle">${state.issueListOpen ? '收起列表' : '展开全部问题'}</button>` +
            (state.issueListOpen
              ? `<div class="issue-list-popover">${issues
                  .map(
                    (item, idx) =>
                      `<button type="button" class="issue-list-row ${idx === state.selectedIssueIndex ? 'active' : ''}" data-pick-issue="${idx}">` +
                        `<span>${idx + 1}. ${escapeHtml(levelSafeIssueTitle(item, idx, state.hintLevel, state.disclosure))}</span>` +
                        `<span class="tag">${item.kind === 'compile' ? '编译' : '测试'}</span>` +
                      `</button>`
                  )
                  .join('')}</div>`
              : '') +
          `</div>`
        : '';

    // 主阅读区内容
    const readingParts = [];
    if (state.unreadNotice) {
      readingParts.push('<button type="button" id="jump-unread-btn" class="new-content-pill">有新内容 ↓</button>');
    }
    if (state.ended) {
      readingParts.push(
        `<div class="notice-box ${state.sessionExpired ? 'warn' : ''}">` +
          `<div class="row-between">` +
            `<span><strong>会话已结束</strong> · ${escapeHtml(state.endedReason)}</span>` +
            `<div class="row-inline">` +
              (state.sessionExpired
                ? `<button type="button" class="btn btn-compact" id="ended-goto-history">查看历史回放</button>`
                : '') +
              `<button type="button" class="btn btn-compact btn-primary" id="ended-new-btn">返回新建诊断</button>` +
            `</div>` +
          `</div>` +
        `</div>`
      );
    }

    if (state.fileModifiedOnDisk && !state.ended) {
      readingParts.push(
        `<div class="notice-box ok" role="status">` +
          `<div class="row-between">` +
            `<span><strong>检测到代码已保存修改</strong> · 可立即重新诊断验证修复进展</span>` +
            `<div class="row-inline">` +
              `<button type="button" id="save-remind-recheck" class="btn btn-compact btn-primary" ${!inTutor ? 'disabled' : ''}>重新诊断</button>` +
              `<button type="button" id="save-remind-dismiss" class="btn btn-compact btn-ghost">忽略</button>` +
            `</div>` +
          `</div>` +
        `</div>`
      );
    }

    if (report?.changes_text) {
      readingParts.push(`<div class="notice-box ok"><strong>本轮变化</strong><div>${escapeHtml(report.changes_text)}</div></div>`);
    }

    if (state.streamingHint) {
      readingParts.push(
        `<div class="surface-card stack-sm">` +
          `<div class="tag">正在生成提示…</div>` +
          `<div id="live-hint-stream" class="hint-prose">${escapeHtml(state.streamingHint.prefix + state.streamingHint.text)}</div>` +
        `</div>`
      );
    } else if (report) {
      if (report.is_empty) {
        const passText = Array.isArray(report.test_run)
          ? `编译通过，${report.test_run[1]} / ${report.test_run[0]} 个测试通过。`
          : '编译通过，未运行测试。';
        readingParts.push(
          `<div class="notice-box ok stack-sm">` +
            `<strong>未发现问题</strong>` +
            `<div>${escapeHtml(passText)}（仅基于当前编译与已运行用例，不保证覆盖全部隐含边界）</div>` +
            `<div class="row-inline">` +
              `<button type="button" class="btn btn-compact" id="zero-view-report">查看报告</button>` +
              (inTutor ? `<button type="button" class="btn btn-compact" id="zero-gen-case">生成边界测试</button>` : '') +
              `<button type="button" class="btn btn-compact btn-ghost" id="zero-goto-notebook">前往错题本复盘</button>` +
            `</div>` +
          `</div>`
        );
        if (state.latestTestSummary && Array.isArray(report.test_run) && report.test_run[0] > 0) {
          readingParts.push(renderTestSummaryHtml(state.latestTestSummary));
        }
      } else if (currentIssue) {
        readingParts.push(
          renderIssueReadingHtml({
            entry: currentIssue.entry,
            kind: currentIssue.kind,
            hintLevel: state.hintLevel,
            disclosure: state.disclosure,
            failedTestCount: (report.test_entries || []).length,
          })
        );
        if (!state.ended) {
          const action = nextStepAction(state.hintLevel);
          readingParts.push(
            `<div class="primary-step-row">` +
              `<button type="button" id="primary-next-btn" class="btn btn-primary" data-cmd="${action.cmd}" ${!inTutor ? 'disabled' : ''}>${escapeHtml(action.label)}</button>` +
            `</div>`
          );
        }
      }
    } else if (busy) {
      readingParts.push('<div class="muted-text">正在收集编译器与测试证据，完成后将在此展示当前问题…</div>');
    }

    // 关键通知（取消 / 预算 / 异常）
    for (const n of state.notices) {
      const cls = n.level === 'error' ? 'err' : n.level === 'warning' ? 'warn' : n.level === 'success' ? 'ok' : '';
      readingParts.push(`<div class="notice-box ${cls}">${escapeHtml(n.message)}</div>`);
    }

    // 对话记录（流式原位替换，绝不重复）
    if (state.dialogueMessages.length > 0) {
      const msgs = state.dialogueMessages
        .map((m, idx) => {
          const isLastAssistant = idx === state.dialogueMessages.length - 1 && m.role === 'assistant' && busy;
          const bodyHtml = isLastAssistant
            ? `<div id="live-dialogue-body" class="dialogue-msg-body">${escapeHtml(m.text)}</div>`
            : `<div class="dialogue-msg-body">${renderSimpleMarkdownHtml(m.text) || escapeHtml(m.text)}</div>`;
          const redactNote = m.redactions > 0
            ? `<div class="field-error-text">已隐藏 ${m.redactions} 处针对当前提交的直接修改代码。</div>`
            : '';
          return (
            `<div class="dialogue-msg ${m.role}">` +
              `<div class="dialogue-msg-role">${m.role === 'user' ? `你的追问（第 ${m.level} 级）` : '导师解答'}</div>` +
              bodyHtml +
              redactNote +
            `</div>`
          );
        })
        .join('');
      readingParts.push(`<div class="dialogue-thread">${msgs}</div>`);
    }

    // 之前的检查折叠区
    if (state.previousRounds.length > 0) {
      readingParts.push(
        `<details class="history-rounds">` +
          `<summary>之前的检查（${state.previousRounds.length} 轮）</summary>` +
          state.previousRounds
            .map((r, i) => `<div class="history-round-item">第 ${state.previousRounds.length - i} 轮 · Hint ${r.hintLevel}/5 · ${escapeHtml(r.summary)}（${r.issueCount} 条）</div>`)
            .join('') +
        `</details>`
      );
    }

    // 底部追问与命令输入区（会话结束时移除）
    const modelNoticeHtml =
      !state.ended && state.hintLevel >= 3 && !state.modelProfile
        ? `<div class="muted-text row-inline"><span>未配置模型，本地诊断与基础提示不受影响；如需自由追问请先配置模型。</span><button type="button" class="text-link-btn" id="goto-settings-model">前往设置</button></div>`
        : '';

    const composerHtml = !state.ended
      ? `<div class="composer-area">` +
          (state.mode === 'dialogue'
            ? `<div class="dialogue-mode-bar">` +
                `<span>当前处于第 ${state.hintLevel} 级概念对话模式</span>` +
                `<button type="button" id="exit-dialogue-btn" class="btn btn-compact" ${!canOperate ? 'disabled' : ''}>返回诊断</button>` +
              `</div>`
            : '') +
          modelNoticeHtml +
          `<div id="diag-slash-menu" class="slash-menu hidden" role="listbox" aria-label="斜杠命令候选"></div>` +
          `<form id="diag-composer-form" class="composer-box">` +
            `<input id="diag-composer-input" class="composer-input" value="${escapeHtml(state.composerDraft)}" placeholder="${escapeHtml(composerPlaceholder(state.hintLevel, state.mode))}" autocomplete="off" ${!canOperate ? 'disabled' : ''}>` +
            `<button type="submit" id="diag-send-btn" class="composer-send-btn" aria-label="发送" ${!canOperate ? 'disabled' : ''}>${ICONS.arrowUp}</button>` +
          `</form>` +
        `</div>`
      : '';

    container.innerHTML = `
      <div class="session-shell">
        <div class="session-header">
          <div class="session-title-group">
            <h1 class="page-title">${escapeHtml(state.title)}</h1>
            <span class="tag tag-orange">${escapeHtml(languageLabel(state.language))}</span>
            ${fullEvidencePill}
          </div>
          <div class="session-actions">
            ${
              !state.ended
                ? `<button type="button" id="recheck-btn" class="btn" ${!inTutor ? 'disabled' : ''}>${ICONS.refresh}<span>重新检查</span></button>`
                : ''
            }
            <div class="more-menu-wrap">
              <button type="button" id="more-menu-btn" class="icon-btn" aria-label="更多操作" aria-expanded="${state.moreMenuOpen}">${ICONS.more}</button>
              ${moreMenuHtml}
            </div>
          </div>
        </div>

        <div class="session-meta-row">
          <details class="session-info-details">
            <summary>会话信息 · ${escapeHtml(state.submissionPath || '当前作业')}</summary>
            <div class="session-info-grid">
              <div class="session-info-item"><strong>题目：</strong><span class="mono">${escapeHtml(state.problemPath || '-')}</span></div>
              <div class="session-info-item"><strong>代码：</strong><span class="mono">${escapeHtml(state.submissionPath || '-')}</span></div>
              <div class="session-info-item"><strong>外部测试：</strong><span class="mono">${escapeHtml(state.testsPath || '未指定')}</span></div>
              <div class="session-info-item"><strong>配置：</strong>深度 ${escapeHtml(state.effort)} · 沙箱 ${escapeHtml(state.sandbox)} · 模型 ${escapeHtml(state.modelProfile || '未配置')}</div>
            </div>
          </details>
          ${stageBarHtml}
        </div>

        ${renderHintStepperHtml(state.hintLevel)}
        ${issueSwitcherHtml}

        <div class="session-columns">
          <div class="reading-main">${readingParts.join('')}</div>
          ${renderContinueLearningRail(currentIssue)}
        </div>

        ${composerHtml}
      </div>
    `;

    bindSessionEvents();
  }

  function bindSessionEvents() {
    const recheckBtn = container.querySelector('#recheck-btn');
    if (recheckBtn) recheckBtn.onclick = () => sendCommand('/recheck');

    const restoreBtn = container.querySelector('#restore-progressive-btn');
    if (restoreBtn) restoreBtn.onclick = () => sendCommand('/evidence off');

    const moreBtn = container.querySelector('#more-menu-btn');
    if (moreBtn) {
      moreBtn.onclick = (e) => {
        e.stopPropagation();
        state.moreMenuOpen = !state.moreMenuOpen;
        renderSessionView();
      };
    }

    container.querySelectorAll('[data-jump-level]').forEach((btn) => {
      btn.onclick = () => {
        state.moreMenuOpen = false;
        sendCommand(`/hint ${btn.dataset.jumpLevel}`);
      };
    });

    container.querySelectorAll('[data-menu-action]').forEach((btn) => {
      btn.onclick = () => {
        state.moreMenuOpen = false;
        const act = btn.dataset.menuAction;
        if (act === 'evidence-on') {
          confirmShowFullEvidence(btn);
        } else if (act === 'evidence-off') {
          sendCommand('/evidence off');
        } else if (act === 'case') {
          sendCommand('/case');
        } else if (act === 'understood') {
          sendCommand('/understood');
        } else if (act === 'notyet') {
          sendCommand('/notyet');
        } else if (act === 'export-report') {
          openReportExportModal(btn);
        } else if (act === 'new-session') {
          confirmNewAssignment(btn);
        } else if (act === 'end-session') {
          endSession();
        }
      };
    });

    const toggleLog = container.querySelector('#toggle-stage-log');
    if (toggleLog) {
      toggleLog.onclick = () => {
        state.stageExpanded = !state.stageExpanded;
        renderSessionView();
      };
    }

    const stopBtn = container.querySelector('#stop-task-btn');
    if (stopBtn) stopBtn.onclick = cancelActiveTask;

    const prevBtn = container.querySelector('#issue-prev-btn');
    if (prevBtn) {
      prevBtn.onclick = () => {
        state.selectedIssueIndex = Math.max(0, state.selectedIssueIndex - 1);
        renderSessionView();
      };
    }
    const nextBtn = container.querySelector('#issue-next-btn');
    if (nextBtn) {
      nextBtn.onclick = () => {
        const maxIdx = Math.max(0, getFlattenedIssues(state.currentReport).length - 1);
        state.selectedIssueIndex = Math.min(maxIdx, state.selectedIssueIndex + 1);
        renderSessionView();
      };
    }
    const listToggle = container.querySelector('#issue-list-toggle');
    if (listToggle) {
      listToggle.onclick = () => {
        state.issueListOpen = !state.issueListOpen;
        renderSessionView();
      };
    }
    container.querySelectorAll('[data-pick-issue]').forEach((btn) => {
      btn.onclick = () => {
        state.selectedIssueIndex = Number(btn.dataset.pickIssue);
        state.issueListOpen = false;
        renderSessionView();
      };
    });

    const primaryNext = container.querySelector('#primary-next-btn');
    if (primaryNext) primaryNext.onclick = () => sendCommand(primaryNext.dataset.cmd);

    const saveRecheck = container.querySelector('#save-remind-recheck');
    if (saveRecheck) {
      saveRecheck.onclick = () => {
        state.fileModifiedOnDisk = false;
        sendCommand('/recheck');
      };
    }
    const saveDismiss = container.querySelector('#save-remind-dismiss');
    if (saveDismiss) {
      saveDismiss.onclick = () => {
        state.fileModifiedOnDisk = false;
        renderSessionView();
      };
    }

    const unreadBtn = container.querySelector('#jump-unread-btn');
    if (unreadBtn) {
      unreadBtn.onclick = () => {
        state.unreadNotice = false;
        renderSessionView();
        window.scrollTo({ top: 0, behavior: 'smooth' });
      };
    }

    const zeroReport = container.querySelector('#zero-view-report');
    if (zeroReport) zeroReport.onclick = () => openReportExportModal(zeroReport);
    const zeroCase = container.querySelector('#zero-gen-case');
    if (zeroCase) zeroCase.onclick = () => sendCommand('/case');
    const zeroNb = container.querySelector('#zero-goto-notebook');
    if (zeroNb) zeroNb.onclick = () => ctx.navigateTo({ tab: 'notebook' });

    const endedHist = container.querySelector('#ended-goto-history');
    if (endedHist) endedHist.onclick = () => ctx.navigateTo({ tab: 'history', subtab: 'sessions' });
    const endedNew = container.querySelector('#ended-new-btn');
    if (endedNew) {
      endedNew.onclick = () => {
        state.view = 'start';
        state.sessionId = null;
        render();
      };
    }

    const gotoModel = container.querySelector('#goto-settings-model');
    if (gotoModel) gotoModel.onclick = () => ctx.navigateTo({ tab: 'settings' });

    const exitDlg = container.querySelector('#exit-dialogue-btn');
    if (exitDlg) exitDlg.onclick = () => sendCommand('exit');

    const telDetails = container.querySelector('#telemetry-details');
    if (telDetails) {
      telDetails.ontoggle = () => { state.statsOpen = telDetails.open; };
    }

    container.querySelectorAll('.goto-lesson-btn').forEach((btn) => {
      btn.onclick = () => ctx.navigateTo({ tab: 'learn', lessonId: btn.dataset.lesson });
    });
    container.querySelectorAll('.goto-drill-btn').forEach((btn) => {
      btn.onclick = () =>
        ctx.navigateTo({
          tab: 'practice',
          language: btn.dataset.lang,
          knowledgePoint: btn.dataset.point,
        });
    });
    const kbBtn = container.querySelector('.goto-kb-btn');
    if (kbBtn) {
      kbBtn.onclick = () =>
        ctx.navigateTo({ tab: 'kb', language: kbBtn.dataset.kbLang || 'rust' });
    }

    // 底部输入框与键盘可控斜杠菜单
    const form = container.querySelector('#diag-composer-form');
    const input = container.querySelector('#diag-composer-input');
    const menu = container.querySelector('#diag-slash-menu');
    if (form && input && menu) {
      const renderSlashMenu = () => {
        const val = input.value.trimStart();
        if (state.mode === 'dialogue' || !val.startsWith('/') || /\s/.test(val)) {
          menu.classList.add('hidden');
          menu.innerHTML = '';
          state.slashActiveIdx = -1;
          return;
        }
        const matches = (ctx.commands || []).filter((c) => c.name.startsWith(val));
        if (matches.length === 0) {
          menu.classList.add('hidden');
          menu.innerHTML = '';
          state.slashActiveIdx = -1;
          return;
        }
        if (state.slashActiveIdx >= matches.length) state.slashActiveIdx = 0;
        menu.innerHTML = matches
          .map(
            (c, i) =>
              `<button type="button" class="slash-item ${i === state.slashActiveIdx ? 'active' : ''}" role="option" data-slash-cmd="${escapeHtml(c.name)}">` +
                `<span class="slash-cmd">${escapeHtml(c.name)}</span>` +
                `<span class="slash-desc">${escapeHtml(c.description)}</span>` +
              `</button>`
          )
          .join('');
        menu.classList.remove('hidden');
        menu.querySelectorAll('[data-slash-cmd]').forEach((item) => {
          item.onclick = () => {
            input.value = `${item.dataset.slashCmd} `;
            state.composerDraft = input.value;
            menu.classList.add('hidden');
            input.focus();
          };
        });
      };

      input.oninput = () => {
        state.composerDraft = input.value;
        state.slashActiveIdx = 0;
        renderSlashMenu();
      };

      input.onkeydown = (e) => {
        if (menu.classList.contains('hidden')) return;
        const items = menu.querySelectorAll('[data-slash-cmd]');
        if (items.length === 0) return;
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          state.slashActiveIdx = (state.slashActiveIdx + 1) % items.length;
          renderSlashMenu();
        } else if (e.key === 'ArrowUp') {
          e.preventDefault();
          state.slashActiveIdx = (state.slashActiveIdx - 1 + items.length) % items.length;
          renderSlashMenu();
        } else if (e.key === 'Escape') {
          e.preventDefault();
          menu.classList.add('hidden');
          state.slashActiveIdx = -1;
        } else if (e.key === 'Enter' && state.slashActiveIdx >= 0) {
          const picked = items[state.slashActiveIdx];
          if (picked && input.value.trim() !== picked.dataset.slashCmd) {
            e.preventDefault();
            input.value = `${picked.dataset.slashCmd} `;
            state.composerDraft = input.value;
            menu.classList.add('hidden');
          }
        }
      };

      form.onsubmit = (e) => {
        e.preventDefault();
        const raw = input.value.trim();
        if (!raw) return;
        if (raw === '/config' || raw === '/model') {
          state.composerDraft = '';
          ctx.navigateTo({ tab: 'settings' });
          return;
        }
        state.composerDraft = '';
        sendCommand(raw);
      };
    }
  }

  function confirmShowFullEvidence(triggerEl) {
    ctx.openConfirmModal({
      triggerEl,
      title: '显示完整证据',
      body: '会提前显示编译器原文和测试输出，提示等级保持不变。恢复逐级提示后无法撤回已经看过的内容。',
      confirmLabel: '确认显示完整证据',
      onConfirm: () => sendCommand('/evidence on'),
    });
  }

  function confirmNewAssignment(triggerEl) {
    if (!isActiveSession()) {
      state.view = 'start';
      state.sessionId = null;
      render();
      return;
    }
    ctx.openConfirmModal({
      triggerEl,
      title: '新建另一份作业诊断',
      body: `当前会话「${state.title}」仍在进行中。返回新建页面将结束当前会话（记录已自动保存到历史会话）。`,
      confirmLabel: '结束并新建',
      danger: true,
      onConfirm: async () => {
        await endSession(true);
        state.view = 'start';
        render();
      },
    });
  }

  function openReportExportModal(triggerEl) {
    const md = state.currentReport?.markdown || state.currentReport?.text || '当前暂无报告内容。';
    const desktopSaveBtn =
      typeof ctx.isDesktopApp === 'function' && ctx.isDesktopApp()
        ? '<button type="button" class="btn btn-compact btn-primary" id="rep-save-native">保存到本地文件</button>'
        : '';
    ctx.showModal({
      triggerEl,
      html: `
        <div class="row-between">
          <h2 id="modal-title" class="section-title">当前诊断报告（Markdown）</h2>
          <div class="row-inline">
            ${desktopSaveBtn}
            <button type="button" class="btn btn-compact" id="rep-close">关闭</button>
          </div>
        </div>
        <div class="muted-text">此报告严格遵循当前提示等级（第 ${state.hintLevel} 级）与证据显示模式。</div>
        <textarea class="code-editor" readonly>${escapeHtml(md)}</textarea>
      `,
      onMount: (root) => {
        root.querySelector('#rep-close').onclick = ctx.closeModal;
        const saveBtn = root.querySelector('#rep-save-native');
        if (saveBtn && typeof ctx.saveNativeMarkdown === 'function') {
          saveBtn.onclick = async () => {
            try {
              const saved = await ctx.saveNativeMarkdown({
                defaultName: `${state.title || 'pada-report'}.md`,
                content: md,
              });
              if (saved) ctx.toast(`已保存到：${saved}`);
            } catch (err) {
              ctx.toast(`保存失败：${err.message}`);
            }
          };
        }
      },
    });
  }

  async function sendCommand(raw) {
    if (!state.sessionId || !state.awaiting) {
      ctx.toast('当前任务尚未完成，请等待完成或停止后再操作');
      return;
    }
    state.awaiting = false;
    state.notices = [];
    renderSessionView();
    try {
      await ctx.apiFetch(`/api/sessions/${encodeURIComponent(state.sessionId)}/commands`, {
        method: 'POST',
        body: { input: raw },
      });
    } catch (err) {
      state.awaiting = true;
      ctx.toast(`发送失败：${err.message}`);
      renderSessionView();
    }
  }

  async function cancelActiveTask() {
    if (!state.sessionId || state.stopping) return;
    state.stopping = true;
    state.stopError = null;
    renderSessionView();
    try {
      await ctx.apiFetch(`/api/sessions/${encodeURIComponent(state.sessionId)}/cancel`, {
        method: 'POST',
        body: {},
      });
    } catch (err) {
      state.stopping = false;
      state.stopError = `停止请求失败：${err.message}`;
      renderSessionView();
    }
  }

  async function endSession(silent = false) {
    if (!state.sessionId) return;
    stopFileWatcher();
    const id = state.sessionId;
    if (state.stream) state.stream.stop();
    state.stream = null;
    state.running = false;
    state.awaiting = false;
    state.ended = true;
    state.endedReason = '用户主动结束会话';
    updateBgBadge();
    try {
      await ctx.apiFetch(`/api/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' });
      if (!silent) ctx.toast('会话已结束并保存');
    } catch (err) {
      if (!silent) ctx.toast(err.message);
    }
    render();
  }

  async function resumeSession(id) {
    try {
      const summary = await ctx.apiFetch('/api/sessions', {
        method: 'POST',
        body: { resume: String(id) },
      });
      attachSession(summary);
    } catch (err) {
      ctx.toast(`恢复会话失败：${err.message}`);
    }
  }

  function render() {
    if (state.view === 'session') renderSessionView();
    else renderStartView();
  }

  document.addEventListener('click', () => {
    if (state.moreMenuOpen) {
      state.moreMenuOpen = false;
      if (state.view === 'session') renderSessionView();
    }
  });

  render();

  return {
    render,
    resumeSession,
    isActiveSession,
    requestRecheck: () => {
      if (state.view === 'session' && state.running && state.awaiting && state.mode === 'tutor') {
        sendCommand('/recheck');
      }
    },
    onActivate: () => {
      updateBreadcrumb();
      if (state.view === 'session') renderSessionView();
      else renderStartView();
    },
  };
}
