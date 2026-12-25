// 04 学习画像独立页：按语言分组呈现服务端计算的掌握度、练习次数、上次练习与复习计划。

import { escapeHtml, languageLabel } from './render.js';

export function createProgressController(container, ctx) {
  async function refresh() {
    ctx.setBreadcrumb('学习画像');
    container.innerHTML = '<div class="muted-text">正在读取学习画像…</div>';
    try {
      const data = await ctx.apiFetch('/api/learning-progress');
      const points = data.points || [];

      if (points.length === 0) {
        container.innerHTML = `
          <div class="editorial-header">
            <div>
              <h1 class="page-title">学习画像</h1>
              <p class="page-subtitle">随作业诊断、预测实验与微练习自动累积，按遗忘曲线更新掌握度。</p>
            </div>
          </div>
          <div class="empty-block">
            <strong>还没有学习记录</strong>
            <p class="muted-text">完成一次概念学习实验或微练习后，这里会展示真实掌握度（不显示虚构百分比）。</p>
            <div class="row-inline">
              <button type="button" id="prog-goto-learn" class="btn btn-primary">前往概念学习</button>
              <button type="button" id="prog-goto-practice" class="btn">做一道微练习</button>
            </div>
          </div>
        `;
        container.querySelector('#prog-goto-learn').onclick = () => ctx.navigateTo({ tab: 'learn' });
        container.querySelector('#prog-goto-practice').onclick = () => ctx.navigateTo({ tab: 'practice' });
        return;
      }

      // 按语言分组
      const grouped = new Map();
      for (const p of points) {
        const key = String(p.language || 'Rust');
        if (!grouped.has(key)) grouped.set(key, []);
        grouped.get(key).push(p);
      }

      const sectionsHtml = Array.from(grouped.entries())
        .map(([lang, list]) => {
          const cards = list
            .map((p) => {
              const reviewText =
                p.next_review_in_days <= 0 ? '建议现在复习' : `${p.next_review_in_days} 天后复习`;
              return `
                <article class="surface-card">
                  <div class="row-between">
                    <strong>${escapeHtml(p.name)}</strong>
                    <span class="tag ${p.weak ? 'tag-warn' : 'tag-ok'}">${Number(p.score_percent)}%</span>
                  </div>
                  <progress class="mastery-bar ${p.weak ? 'weak' : ''}" max="100" value="${Number(p.score_percent)}"></progress>
                  <div class="muted-text">${p.practice_count} 次练习 · ${escapeHtml(p.last_practiced)} · ${reviewText}</div>
                </article>`;
            })
            .join('');
          return `
            <section class="stack-md">
              <h2 class="section-title">${escapeHtml(languageLabel(lang))}</h2>
              <div class="progress-grid">${cards}</div>
            </section>`;
        })
        .join('');

      container.innerHTML = `
        <div class="editorial-header">
          <div>
            <h1 class="page-title">学习画像</h1>
            <p class="page-subtitle">共记录 ${points.length} 个知识点，其中待巩固薄弱点 ${Number(data.weak_count || 0)} 项。</p>
          </div>
          <button type="button" id="prog-start-review" class="btn btn-primary">去针对练习复习</button>
        </div>
        <div class="stack-lg">${sectionsHtml}</div>
      `;

      container.querySelector('#prog-start-review').onclick = () => ctx.navigateTo({ tab: 'practice' });
    } catch (err) {
      container.innerHTML = `<div class="notice-box err">读取学习画像失败：${escapeHtml(err.message)}</div>`;
    }
  }

  return {
    onActivate: () => refresh(),
  };
}
