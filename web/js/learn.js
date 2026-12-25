// 04 概念学习中心：左侧语言 + 关键词/错误码筛选与目录，右侧核心直觉、正误对照、预测实验与自由沙箱。

import { escapeHtml, languageLabel, safeUrl } from './render.js';

export function createLearnController(container, ctx) {
  const state = {
    viewMode: 'catalog', // 'catalog' | 'path'
    langFilter: '',
    pathLang: 'rust',
    searchQuery: '',
    topics: [],
    pathData: null,
    selectedId: null,
    lessonDetail: null,
    loadingLesson: false,
    mobilePane: 'list',
  };

  let searchTimer = null;

  async function loadPath() {
    try {
      state.pathData = await ctx.apiFetch(
        `/api/learn/path?language=${encodeURIComponent(state.pathLang)}`
      );
      renderShell();
    } catch (err) {
      ctx.toast(`加载学习路径失败：${err.message}`);
    }
  }

  function renderPathViewHtml() {
    if (!state.pathData) return '<div class="muted-text">正在生成学习路径…</div>';
    const p = state.pathData;
    const stages = new Map();
    for (const node of p.nodes || []) {
      if (!stages.has(node.stage)) stages.set(node.stage, []);
      stages.get(node.stage).push(node);
    }

    const nextBanner = p.next_action
      ? `<div class="notice-box ok row-between">` +
          `<div class="stack-sm">` +
            `<strong>建议下一步：${escapeHtml(p.next_action.title)}</strong>` +
            `<span class="muted-text">${escapeHtml(p.next_action.reason)}</span>` +
          `</div>` +
          `<button type="button" class="btn btn-primary btn-compact path-open-lesson" data-lesson="${escapeHtml(p.next_action.lesson_id)}">开始这一课 →</button>` +
        `</div>`
      : '';

    const stageBlocks = Array.from(stages.entries())
      .map(([stageNum, nodes]) => {
        const cards = nodes
          .map((n) => {
            const badgeMap = {
              mastered: ['tag-ok', '已掌握'],
              needs_review: ['tag-warn', '需复习'],
              recommended: ['tag-orange', '建议下一步'],
              available: ['', '可学习'],
              locked: ['', '前置待学'],
            };
            const [cls, label] = badgeMap[n.status] || ['', n.status];
            const masteryText = n.mastery_percent !== null && n.mastery_percent !== undefined
              ? `${n.mastery_percent}%`
              : '未练习';
            return `
              <article class="surface-card stack-sm">
                <div class="row-between">
                  <strong>${escapeHtml(n.title)}</strong>
                  <span class="tag ${cls}">${label}</span>
                </div>
                <div class="muted-text">${escapeHtml(n.knowledge_point_name)} · 掌握度 ${masteryText} · ${n.challenge_count} 道实验 · ${n.drill_count} 道微练习</div>
                ${
                  n.mastery_percent !== null && n.mastery_percent !== undefined
                    ? `<progress class="mastery-bar ${n.status === 'needs_review' ? 'weak' : ''}" max="100" value="${Number(n.mastery_percent)}"></progress>`
                    : ''
                }
                <div class="row-inline">
                  <button type="button" class="btn btn-compact ${n.status === 'recommended' ? 'btn-primary' : ''} path-open-lesson" data-lesson="${escapeHtml(n.lesson_id)}">学习概念</button>
                  ${
                    n.drill_count > 0
                      ? `<button type="button" class="btn btn-compact path-open-drill" data-lang="${escapeHtml(String(n.language).toLowerCase())}" data-point="${escapeHtml(n.knowledge_point)}">做微练习</button>`
                      : ''
                  }
                </div>
              </article>`;
          })
          .join('');
        return `
          <section class="stack-md">
            <h2 class="section-title">阶段 ${stageNum}</h2>
            <div class="progress-grid">${cards}</div>
          </section>`;
      })
      .join('');

    return `
      <div class="stack-lg">
        <div class="row-between">
          <div class="lang-pills" role="group" aria-label="选择学习路径语言">
            ${[
              ['rust', 'Rust'],
              ['c', 'C'],
              ['cpp', 'C++'],
              ['python', 'Python'],
            ]
              .map(
                ([val, label]) =>
                  `<button type="button" class="lang-pill ${state.pathLang === val ? 'active' : ''}" data-path-lang="${val}">${label}</button>`
              )
              .join('')}
          </div>
          <span class="muted-text">已掌握 ${p.mastered_count} / ${p.total_nodes} · 需复习 ${p.needs_review_count}</span>
        </div>
        ${nextBanner}
        ${stageBlocks}
      </div>
    `;
  }

  async function loadTopics(preferredLessonId = null) {
    const qs = new URLSearchParams();
    if (state.langFilter) qs.set('language', state.langFilter);
    if (state.searchQuery.trim()) qs.set('q', state.searchQuery.trim());
    try {
      const data = await ctx.apiFetch(`/api/learn/topics?${qs.toString()}`);
      state.topics = data.topics || [];
      if (preferredLessonId) {
        state.selectedId = preferredLessonId;
      } else if (!state.topics.some((t) => t.id === state.selectedId)) {
        state.selectedId = state.topics[0]?.id || null;
      }
      renderShell();
      if (state.selectedId) {
        await loadLessonDetail(state.selectedId);
      } else {
        state.lessonDetail = null;
        renderDetail();
      }
    } catch (err) {
      ctx.toast(`加载课程失败：${err.message}`);
    }
  }

  async function loadLessonDetail(id) {
    state.selectedId = id;
    state.loadingLesson = true;
    renderDetail();
    try {
      state.lessonDetail = await ctx.apiFetch(`/api/learn/lesson?topic=${encodeURIComponent(id)}`);
    } catch (err) {
      state.lessonDetail = { error: err.message };
    }
    state.loadingLesson = false;
    renderTopicListOnly();
    renderDetail();
  }

  function renderTopicListOnly() {
    const list = container.querySelector('#learn-topic-list');
    if (!list) return;
    if (state.topics.length === 0) {
      list.innerHTML = '<div class="empty-block">没有匹配的课程，请更换语言或关键词。</div>';
      return;
    }
    list.innerHTML = state.topics
      .map(
        (t) => `
        <button type="button" class="catalog-item ${t.id === state.selectedId ? 'active' : ''}" data-topic-id="${escapeHtml(t.id)}">
          <div class="row-between">
            <span class="tag">${escapeHtml(languageLabel(t.language))}</span>
            <span class="muted-text">${t.challenge_count} 道实验</span>
          </div>
          <span class="catalog-item-title">${escapeHtml(t.title)}</span>
          <div class="catalog-item-meta">${escapeHtml(t.knowledge_point_name)}${t.error_codes?.length ? ` · ${escapeHtml(t.error_codes.slice(0, 2).join(', '))}` : ''}</div>
        </button>`
      )
      .join('');

    list.querySelectorAll('[data-topic-id]').forEach((btn) => {
      btn.onclick = () => {
        state.mobilePane = 'detail';
        loadLessonDetail(btn.dataset.topicId);
      };
    });
  }

  function renderDetail() {
    const pane = container.querySelector('#learn-detail-pane');
    if (!pane) return;
    if (state.loadingLesson) {
      pane.innerHTML = '<div class="muted-text">正在加载课程内容…</div>';
      return;
    }
    if (!state.lessonDetail) {
      pane.innerHTML = '<div class="empty-block">从左侧选择一个概念卡片开始学习。</div>';
      return;
    }
    if (state.lessonDetail.error) {
      pane.innerHTML = `<div class="notice-box err">${escapeHtml(state.lessonDetail.error)}</div>`;
      return;
    }

    const detail = state.lessonDetail;
    const l = detail.lesson;
    const pitfalls = (l.common_pitfalls || []).map((p) => `<li>${escapeHtml(p)}</li>`).join('');
    const refs = (detail.references || [])
      .map(
        (r) =>
          `<div class="stack-sm">` +
            `<a href="${safeUrl(r.url)}" target="_blank" rel="noopener noreferrer">${escapeHtml(r.section)} ↗</a>` +
            `<span class="muted-text">${escapeHtml(r.source_name)} · 版本 ${escapeHtml(r.version)} · ${escapeHtml(r.reason)}</span>` +
          `</div>`
      )
      .join('');

    const challengesHtml = (l.challenges || [])
      .map(
        (ch, idx) => `
        <div class="surface-card stack-md" data-challenge="${escapeHtml(ch.id)}">
          <h3 class="section-title">预测实验 ${idx + 1}</h3>
          <div>${escapeHtml(ch.prompt)}</div>
          <pre class="code-block">${escapeHtml(ch.code)}</pre>
          <div class="stack-sm">
            ${ch.choices
              .map(
                (choice, ci) =>
                  `<label class="checkbox-item"><input type="radio" name="ch-${escapeHtml(ch.id)}" value="${ci}"><span>${ci + 1}. ${escapeHtml(choice)}</span></label>`
              )
              .join('')}
          </div>
          <div class="row-inline">
            <button type="button" class="btn btn-primary run-quiz-btn" data-challenge="${escapeHtml(ch.id)}">提交预测并在沙箱运行</button>
          </div>
          <div class="quiz-result"></div>
        </div>`
      )
      .join('');

    pane.innerHTML = `
      <div class="stack-lg">
        <div class="row-between">
          <div>
            <h2 class="page-title">${escapeHtml(l.title)}</h2>
            <div class="detail-subline">${escapeHtml(languageLabel(l.language))} · ${escapeHtml(detail.knowledge_point_name)}${l.error_codes?.length ? ` · ${escapeHtml(l.error_codes.join(' / '))}` : ''}</div>
          </div>
          <button type="button" id="learn-goto-practice" class="btn btn-compact" data-lang="${escapeHtml(String(l.language).toLowerCase())}" data-point="${escapeHtml(l.knowledge_point || '')}">同类微练习 →</button>
        </div>

        <div>${escapeHtml(l.summary)}</div>

        <div class="notice-box ok">
          <strong>核心直觉</strong>
          <div>${escapeHtml(l.intuition)}</div>
        </div>

        <div class="two-col-row">
          <div class="stack-sm">
            <span class="field-label">常见错误写法</span>
            <pre class="code-block">${escapeHtml(l.bad_example)}</pre>
          </div>
          <div class="stack-sm">
            <span class="field-label">推荐写法</span>
            <pre class="code-block">${escapeHtml(l.good_example)}</pre>
          </div>
        </div>

        ${pitfalls ? `<div class="stack-sm"><h3 class="section-title">常见误区</h3><ul>${pitfalls}</ul></div>` : ''}

        ${refs ? `<div class="surface-card stack-md"><h3 class="section-title">Rust 官方参考资料（本地知识库）</h3>${refs}</div>` : ''}

        ${challengesHtml}

        <div class="surface-card stack-md">
          <h3 class="section-title">自由沙箱实验</h3>
          <div class="muted-text">修改下方代码并在真实工具链沙箱中运行，不会影响你的作业文件。</div>
          <textarea id="learn-free-code" class="code-editor">${escapeHtml(l.good_example)}</textarea>
          <div class="row-inline">
            <input id="learn-free-stdin" class="input-control mono" placeholder="可选标准输入 stdin">
            <button type="button" id="learn-free-run" class="btn btn-primary">沙箱运行</button>
          </div>
          <div id="learn-free-result"></div>
        </div>
      </div>
    `;

    const pracBtn = pane.querySelector('#learn-goto-practice');
    if (pracBtn) {
      pracBtn.onclick = () =>
        ctx.navigateTo({
          tab: 'practice',
          language: pracBtn.dataset.lang,
          knowledgePoint: pracBtn.dataset.point,
        });
    }

    pane.querySelectorAll('.run-quiz-btn').forEach((btn) => {
      btn.onclick = async () => {
        const chId = btn.dataset.challenge;
        const card = pane.querySelector(`[data-challenge="${chId}"]`);
        const selected = card.querySelector(`input[name="ch-${chId}"]:checked`);
        if (!selected) {
          ctx.toast('请先选择一个预测结果，再运行沙箱验证');
          return;
        }
        const resEl = card.querySelector('.quiz-result');
        resEl.innerHTML = '<div class="muted-text">正在真实工具链沙箱中编译并运行…</div>';
        try {
          const out = await ctx.apiFetch('/api/learn/experiment', {
            method: 'POST',
            body: {
              lesson_id: l.id,
              challenge_id: chId,
              choice: Number(selected.value),
            },
          });
          // 分开展示「预测是否正确」和「程序是否编译/运行成功」
          const predictBox = out.user_passed
            ? '<div class="notice-box ok"><strong>预测结果：答对了</strong><div>已计入学习画像。</div></div>'
            : '<div class="notice-box warn"><strong>预测结果：与实际不符</strong><div>对照右侧真实程序结果再看一遍原因。</div></div>';
          const programStatus = !out.compiled
            ? '<div class="notice-box err"><strong>程序状态：编译失败</strong><div>编译器拒绝了这段代码（如果你预测的正是编译失败，依然算答对）。</div></div>'
            : out.runtime_error
              ? '<div class="notice-box warn"><strong>程序状态：运行异常</strong><div>程序通过了编译，但在运行时抛出错误。</div></div>'
              : '<div class="notice-box ok"><strong>程序状态：编译并运行成功</strong><div>程序正常退出并产生下方输出。</div></div>';
          const realDetail = !out.compiled
            ? out.compile_output
            : out.runtime_error
              ? `${out.runtime_error}${out.stdout ? `\n标准输出：\n${out.stdout}` : ''}`
              : out.stdout === ''
                ? '<空输出>'
                : out.stdout;

          resEl.innerHTML = `
            <div class="verdict-grid">${predictBox}${programStatus}</div>
            ${out.explanation ? `<div class="notice-box">${escapeHtml(out.explanation)}</div>` : ''}
            <pre class="code-block wrap">${escapeHtml(realDetail)}</pre>
          `;
        } catch (err) {
          resEl.innerHTML = `<div class="notice-box err">运行失败：${escapeHtml(err.message)}</div>`;
        }
      };
    });

    pane.querySelector('#learn-free-run').onclick = async () => {
      const resEl = pane.querySelector('#learn-free-result');
      resEl.innerHTML = '<div class="muted-text">正在运行…</div>';
      try {
        const out = await ctx.apiFetch('/api/learn/experiment', {
          method: 'POST',
          body: {
            language: String(l.language).toLowerCase(),
            code: pane.querySelector('#learn-free-code').value,
            stdin: pane.querySelector('#learn-free-stdin').value,
          },
        });
        const label = !out.compiled
          ? '编译失败'
          : out.runtime_error
            ? '运行错误'
            : '运行成功';
        const body = !out.compiled
          ? out.compile_output
          : out.runtime_error
            ? `${out.runtime_error}\n${out.stdout || ''}`
            : out.stdout === ''
              ? '<空输出>'
              : out.stdout;
        resEl.innerHTML = `
          <div class="stack-sm">
            <span class="tag ${out.compiled && !out.runtime_error ? 'tag-ok' : 'tag-err'}">${label}</span>
            <pre class="code-block wrap">${escapeHtml(body)}</pre>
          </div>
        `;
      } catch (err) {
        resEl.innerHTML = `<div class="notice-box err">${escapeHtml(err.message)}</div>`;
      }
    };
  }

  function renderShell() {
    ctx.setBreadcrumb(
      state.viewMode === 'path' ? '概念学习 / 学习路径' : '概念学习 / 课程目录'
    );
    const bodyHtml =
      state.viewMode === 'path'
        ? renderPathViewHtml()
        : `<div class="split-catalog">
            <div class="catalog-sidebar">
              <div class="lang-pills" role="group" aria-label="按语言筛选课程">
                ${[
                  ['', '全部'],
                  ['rust', 'Rust'],
                  ['c', 'C'],
                  ['cpp', 'C++'],
                  ['python', 'Python'],
                ]
                  .map(
                    ([val, label]) =>
                      `<button type="button" class="lang-pill ${state.langFilter === val ? 'active' : ''}" data-learn-lang="${val}">${label}</button>`
                  )
                  .join('')}
              </div>
              <input id="learn-search-input" class="input-control" type="search" value="${escapeHtml(state.searchQuery)}" placeholder="筛选关键词或错误码（如 E0382、指针）">
              <div id="learn-topic-list" class="catalog-list"></div>
            </div>
            <div id="learn-detail-pane"></div>
          </div>`;

    container.innerHTML = `
      <div class="editorial-header">
        <div>
          <h1 class="page-title">概念学习</h1>
          <p class="page-subtitle">离线多语言概念卡片与分阶段新手学习路径，支持真实沙箱预测实验。</p>
        </div>
        <div class="segmented" role="group" aria-label="概念学习视图">
          <button type="button" class="segmented-btn ${state.viewMode === 'catalog' ? 'active' : ''}" data-learn-view="catalog">课程目录</button>
          <button type="button" class="segmented-btn ${state.viewMode === 'path' ? 'active' : ''}" data-learn-view="path">学习路径</button>
        </div>
      </div>

      ${bodyHtml}
    `;

    container.querySelectorAll('[data-learn-view]').forEach((btn) => {
      btn.onclick = () => {
        state.viewMode = btn.dataset.learnView;
        if (state.viewMode === 'path') loadPath();
        else loadTopics();
      };
    });

    if (state.viewMode === 'path') {
      container.querySelectorAll('[data-path-lang]').forEach((btn) => {
        btn.onclick = () => {
          state.pathLang = btn.dataset.pathLang;
          loadPath();
        };
      });
      container.querySelectorAll('.path-open-lesson').forEach((btn) => {
        btn.onclick = () => {
          state.viewMode = 'catalog';
          state.langFilter = state.pathLang;
          loadTopics(btn.dataset.lesson);
        };
      });
      container.querySelectorAll('.path-open-drill').forEach((btn) => {
        btn.onclick = () =>
          ctx.navigateTo({
            tab: 'practice',
            language: btn.dataset.lang,
            knowledgePoint: btn.dataset.point,
          });
      });
      return;
    }

    renderTopicListOnly();
    renderDetail();

    container.querySelectorAll('[data-learn-lang]').forEach((btn) => {
      btn.onclick = () => {
        state.langFilter = btn.dataset.learnLang;
        loadTopics();
      };
    });

    const searchInput = container.querySelector('#learn-search-input');
    searchInput.oninput = () => {
      state.searchQuery = searchInput.value;
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => loadTopics(), 180);
    };
  }

  return {
    onActivate: (params = {}) => {
      if (params.viewMode) state.viewMode = params.viewMode;
      if (params.lessonId) state.viewMode = 'catalog';
      if (params.language !== undefined) state.langFilter = params.language;
      if (params.query !== undefined) state.searchQuery = params.query;
      if (state.viewMode === 'path') loadPath();
      else loadTopics(params.lessonId || null);
    },
  };
}
