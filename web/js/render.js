// 纯渲染与匹配函数（零内联 style 属性、严格逐级隐藏、支持 node --test 离线单元测试）。

import { ICONS } from './icons.js';

export const HINT_STEPS = [
  { level: 1, name: '类别', full: '错误类别' },
  { level: 2, name: '位置', full: '错误位置' },
  { level: 3, name: '知识点', full: '相关知识点' },
  { level: 4, name: '方向', full: '修改方向' },
  { level: 5, name: '参考', full: '参考方案' },
];

export function escapeHtml(text) {
  return String(text ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function safeUrl(url) {
  const s = String(url ?? '').trim();
  if (s.startsWith('https://') || s.startsWith('http://')) {
    return escapeHtml(s);
  }
  return '#';
}

export function languageLabel(lang) {
  const map = { rust: 'Rust', c: 'C', cpp: 'C++', python: 'Python' };
  const key = String(lang || '').toLowerCase();
  return map[key] || String(lang || '');
}

/** 渲染五步水平提示进度条（桌面 5 步 + 移动端精简文案）。 */
export function renderHintStepperHtml(level) {
  const current = Math.max(1, Math.min(5, Number(level || 1)));
  const currentStep = HINT_STEPS[current - 1];
  const nodes = [];
  for (let i = 0; i < HINT_STEPS.length; i += 1) {
    const step = HINT_STEPS[i];
    const state = step.level < current ? 'done' : step.level === current ? 'current' : 'upcoming';
    const circleInner = state === 'done' ? ICONS.check : String(step.level);
    nodes.push(
      `<div class="step-node ${state}" aria-current="${state === 'current' ? 'step' : 'false'}">` +
        `<span class="step-circle" aria-hidden="true">${circleInner}</span>` +
        `<span class="step-label">${escapeHtml(step.name)}</span>` +
      `</div>`
    );
    if (i < HINT_STEPS.length - 1) {
      nodes.push(`<div class="step-connector ${step.level < current ? 'done' : ''}" aria-hidden="true"></div>`);
    }
  }
  return (
    `<div class="stepper-bar" role="list" aria-label="提示进度，当前第 ${current} 级：${escapeHtml(currentStep.name)}">${nodes.join('')}</div>` +
    `<div class="stepper-compact">提示 ${current} / 5 · ${escapeHtml(currentStep.name)}</div>`
  );
}

/** 根据当前提示等级返回主操作按钮文案与命令。 */
export function nextStepAction(level) {
  switch (Number(level || 1)) {
    case 1:
      return { label: '下一提示 · 查看位置 →', cmd: '/next' };
    case 2:
      return { label: '下一提示 · 相关知识点 →', cmd: '/next' };
    case 3:
      return { label: '下一提示 · 修改方向 →', cmd: '/next' };
    case 4:
      return { label: '查看参考方案 →', cmd: '/next' };
    default:
      return { label: '重新检查', cmd: '/recheck' };
  }
}

/** 根据提示等级和对话模式返回底部输入框占位文案。 */
export function composerPlaceholder(level, mode = 'tutor') {
  if (mode === 'dialogue') {
    return '继续追问当前问题，或点击上方「返回诊断」结束对话…';
  }
  const n = Number(level || 1);
  if (n <= 2) return '输入 / 查看命令，第 3 级可追问概念';
  if (n === 3) return '围绕这个概念提问…';
  if (n === 4) return '围绕修改方向提问…';
  return '围绕参考思路提问…';
}

/** 保留空白与换行，空串明确标注「空输出」。 */
export function formatOutputValueHtml(value) {
  if (value === null || value === undefined) {
    return '<span class="empty-output-pill">未提供</span>';
  }
  if (String(value) === '') {
    return '<span class="empty-output-pill">空输出</span>';
  }
  return `<pre class="io-box-pre">${escapeHtml(value)}</pre>`;
}

/** 渲染红绿行级修复 Diff（- 删除行 / + 新增行）。 */
export function renderDiffHtml(diffText) {
  const lines = String(diffText || '').split(/\r?\n/);
  const rows = lines
    .filter((line, idx) => !(idx === lines.length - 1 && line === ''))
    .map((line) => {
      let cls = 'ctx';
      if (line.startsWith('-') && !line.startsWith('---')) cls = 'del';
      else if (line.startsWith('+') && !line.startsWith('+++')) cls = 'add';
      return `<div class="diff-line ${cls}">${escapeHtml(line)}</div>`;
    });
  return `<div class="diff-frame" role="region" aria-label="修复前后代码差异">${rows.join('')}</div>`;
}

/** 将简单 Markdown（代码块与行内代码、分段）安全转为 HTML。 */
export function renderSimpleMarkdownHtml(text) {
  const raw = String(text || '');
  if (!raw.trim()) return '';
  const blocks = raw.split(/```/);
  const out = [];
  for (let i = 0; i < blocks.length; i += 1) {
    if (i % 2 === 1) {
      const codeBody = blocks[i].replace(/^[a-zA-Z0-9_+-]*\r?\n/, '');
      out.push(`<pre class="code-block">${escapeHtml(codeBody.replace(/\n$/, ''))}</pre>`);
    } else {
      const paras = blocks[i]
        .split(/\n{2,}/)
        .map((p) => p.trim())
        .filter(Boolean);
      for (const p of paras) {
        const inline = escapeHtml(p).replace(/`([^`]+)`/g, '<code>$1</code>');
        out.push(`<p>${inline}</p>`);
      }
    }
  }
  return out.join('');
}

/** 将一条编译或测试诊断条目渲染为 §02 规格的主阅读区 HTML。 */
export function renderIssueReadingHtml({
  entry,
  kind,
  hintLevel,
  disclosure = 'progressive',
  failedTestCount = 0,
}) {
  const level = Number(entry?.hint_level || hintLevel || 1);
  const full = disclosure === 'full_evidence';
  const showLoc = full || level >= 2;
  const showConcept = full || level >= 3;
  const showEvidence = full || level >= 4;
  const parts = [];

  // 1. 错误类别 + (L3+) 错误码或运行期异常/Sanitizer 标识
  parts.push('<div class="issue-kicker-row">');
  parts.push(
    `<span class="issue-category">${ICONS.alert}<span>${escapeHtml(entry.category || (kind === 'compile' ? '编译错误' : '逻辑错误'))}</span></span>`
  );
  const badgeCode = entry.code || entry.runtime_exception;
  if (showConcept && badgeCode) {
    parts.push(`<span class="tag tag-code">${escapeHtml(badgeCode)}</span>`);
  }
  parts.push('</div>');

  // 2. 标题：L1 仅类别/数量；L2 位置或用例名；L3+ 概念主标题
  if (showConcept && Array.isArray(entry.knowledge_points) && entry.knowledge_points.length > 0) {
    parts.push(`<h2 class="issue-heading">${escapeHtml(entry.knowledge_points.join(' · '))}</h2>`);
  } else if (kind === 'test' && !showLoc) {
    const countText = failedTestCount > 0 ? `有 ${failedTestCount} 个测试未通过` : '测试未通过';
    parts.push(`<h2 class="issue-heading">${escapeHtml(countText)}</h2>`);
  } else if (kind === 'test' && showLoc && entry.name) {
    parts.push(`<h2 class="issue-heading">${escapeHtml(entry.name)}</h2>`);
  } else if (kind === 'compile' && !showLoc) {
    parts.push('<h2 class="issue-heading">代码未能通过编译</h2>');
  } else if (kind === 'compile' && showLoc) {
    parts.push(`<h2 class="issue-heading">${escapeHtml(entry.location || '未知位置')}</h2>`);
  }

  // 3. 已知位置与单行源码（L2+）
  if (showLoc && kind === 'compile') {
    parts.push(`<div class="issue-location">${escapeHtml(entry.location || '未知位置')}</div>`);
    if (entry.source_snippet) {
      const lineno = entry.source_line ? String(entry.source_line) : '';
      parts.push(
        `<div class="code-strip">` +
          (lineno ? `<span class="code-strip-lineno">${escapeHtml(lineno)}</span>` : '') +
          `<pre class="code-strip-content">${escapeHtml(entry.source_snippet)}</pre>` +
        `</div>`
      );
    }
  } else if (showLoc && kind === 'test') {
    const locParts = [];
    if (entry.name && showConcept) locParts.push(`失败用例：${entry.name}`);
    if (entry.runtime_location) locParts.push(entry.runtime_location);
    if (locParts.length > 0) {
      parts.push(`<div class="issue-location">${escapeHtml(locParts.join(' · '))}</div>`);
    }
    if (entry.runtime_source_snippet) {
      const lineno = entry.runtime_source_line ? String(entry.runtime_source_line) : '';
      parts.push(
        `<div class="code-strip">` +
          (lineno ? `<span class="code-strip-lineno">${escapeHtml(lineno)}</span>` : '') +
          `<pre class="code-strip-content">${escapeHtml(entry.runtime_source_snippet)}</pre>` +
        `</div>`
      );
    }
  }

  // 4. 当前提示正文
  if (entry.hint) {
    parts.push(`<div class="hint-prose">${renderSimpleMarkdownHtml(entry.hint)}</div>`);
  }

  // 5. Level 3+「想一想」自检问题
  if (showConcept && entry.self_check_question) {
    parts.push(
      `<div class="think-callout">` +
        `<span class="think-icon" aria-hidden="true">${ICONS.bulb}</span>` +
        `<div>` +
          `<div class="think-title">想一想</div>` +
          `<div class="think-body">${escapeHtml(entry.self_check_question)}</div>` +
        `</div>` +
      `</div>`
    );
  }

  // 6. Level 4+ 原始证据（编译消息 / 输入输出对照 / 运行错误）
  if (showEvidence && kind === 'compile' && entry.message) {
    parts.push(
      `<div class="io-box">` +
        `<div class="io-box-label">编译器原文</div>` +
        `<pre class="io-box-pre">${escapeHtml(entry.message)}</pre>` +
      `</div>`
    );
  }

  if (showEvidence && kind === 'test') {
    if (entry.input !== null && entry.input !== undefined) {
      parts.push(
        `<div class="io-box">` +
          `<div class="io-box-label">测试输入</div>` +
          formatOutputValueHtml(entry.input) +
        `</div>`
      );
    }
    if (
      (entry.expected_output !== null && entry.expected_output !== undefined) ||
      (entry.actual_output !== null && entry.actual_output !== undefined)
    ) {
      parts.push(
        `<div class="io-compare-grid">` +
          `<div class="io-box"><div class="io-box-label">期望输出</div>${formatOutputValueHtml(entry.expected_output)}</div>` +
          `<div class="io-box"><div class="io-box-label">实际输出</div>${formatOutputValueHtml(entry.actual_output)}</div>` +
        `</div>`
      );
    }
    if (entry.runtime_error) {
      parts.push(
        `<div class="notice-box err">` +
          `<strong>运行错误</strong>` +
          `<pre class="io-box-pre">${escapeHtml(entry.runtime_error)}</pre>` +
        `</div>`
      );
    }
  }

  // 6.5 逻辑错误手推追踪引导（L3 仅边界自检，L4+ 含确定性差异观察与 3 步手推清单）
  if (kind === 'test' && showConcept && entry.trace_guide) {
    const tg = entry.trace_guide;
    const checks = Array.isArray(tg.boundary_checks) ? tg.boundary_checks : [];
    const steps = showEvidence && Array.isArray(tg.trace_steps) ? tg.trace_steps : [];
    const diffHint = showEvidence && tg.output_diff_hint ? tg.output_diff_hint : null;
    if (diffHint || checks.length > 0 || steps.length > 0) {
      const inner = [];
      if (diffHint) {
        inner.push(`<div><strong>差异观察：</strong>${escapeHtml(diffHint)}</div>`);
      }
      if (steps.length > 0) {
        inner.push(
          `<div class="stack-sm"><strong>手推追踪步骤</strong><ol class="trace-list">${steps
            .map((s) => `<li>${escapeHtml(s)}</li>`)
            .join('')}</ol></div>`
        );
      }
      if (checks.length > 0) {
        inner.push(
          `<div class="stack-sm"><strong>边界自检</strong><ul class="trace-list">${checks
            .map((c) => `<li>${escapeHtml(c)}</li>`)
            .join('')}</ul></div>`
        );
      }
      parts.push(`<div class="surface-card stack-sm">${inner.join('')}</div>`);
    }
  }

  // 7. Level 5 编辑器修改提醒
  if (level >= 5) {
    parts.push('<div class="editor-reminder">请在编辑器里修改并保存，再回来点击「重新检查」。</div>');
  }

  return parts.join('');
}

/** 按同语言 + 知识点规范键精确匹配本地课程与微练习（不跨语言匹配）。 */
export function matchContinueLearning({
  language,
  knowledgePointKeys = [],
  knowledgePoints = [],
  errorCode = null,
  topics = [],
  drills = [],
}) {
  const lang = String(language || '').toLowerCase();
  const keys = new Set((knowledgePointKeys || []).map((k) => String(k).toLowerCase()));
  const names = new Set((knowledgePoints || []).map((k) => String(k).toLowerCase()));
  const code = errorCode ? String(errorCode).toUpperCase() : null;

  const matchedLessons = (topics || []).filter((t) => {
    if (String(t.language || '').toLowerCase() !== lang) return false;
    if (code && Array.isArray(t.error_codes) && t.error_codes.some((c) => String(c).toUpperCase() === code)) {
      return true;
    }
    if (keys.size > 0 && keys.has(String(t.knowledge_point || '').toLowerCase())) {
      return true;
    }
    if (names.size > 0 && names.has(String(t.knowledge_point_name || '').toLowerCase())) {
      return true;
    }
    return false;
  });

  const matchedDrills = (drills || []).filter((d) => {
    if (String(d.language || '').toLowerCase() !== lang) return false;
    if (keys.size > 0 && keys.has(String(d.knowledge_point || '').toLowerCase())) {
      return true;
    }
    if (names.size > 0 && names.has(String(d.knowledge_point_name || '').toLowerCase())) {
      return true;
    }
    return false;
  });

  return { matchedLessons, matchedDrills };
}

/** 兼容旧调用与单测：将整份 DiagnosticReportReady 渲染为完整可读 HTML（零内联 style）。 */
export function renderReportReadyHtml(event) {
  const blocks = [];
  if (event.changes_text) {
    blocks.push(`<div class="notice-box">${escapeHtml(event.changes_text)}</div>`);
  }
  if (event.is_empty) {
    const okMsg = Array.isArray(event.test_run)
      ? `编译通过，${event.test_run[1]} / ${event.test_run[0]} 个测试通过。`
      : '编译通过，未运行测试。';
    blocks.push(`<div class="notice-box ok">${escapeHtml(okMsg)}</div>`);
    return blocks.join('');
  }
  const failedTestCount = (event.test_entries || []).length;
  for (const entry of event.compile_entries || []) {
    blocks.push(
      `<article class="surface-card" data-kind="compile">${renderIssueReadingHtml({
        entry,
        kind: 'compile',
        hintLevel: event.hint_level,
        disclosure: event.disclosure,
      })}</article>`
    );
  }
  for (const entry of event.test_entries || []) {
    blocks.push(
      `<article class="surface-card" data-kind="logic">${renderIssueReadingHtml({
        entry,
        kind: 'test',
        hintLevel: event.hint_level,
        disclosure: event.disclosure,
        failedTestCount,
      })}</article>`
    );
  }
  return blocks.join('');
}

export function renderTestSummaryHtml(event) {
  const total = Number(event.total || 0);
  const passed = Number(event.passed || 0);
  const failed = total - passed;
  const head = `测试结果：${passed} / ${total} 通过`;
  const rows = [];
  const hasVisibleNames = (event.cases || []).some((c) => c.name);
  if (!hasVisibleNames && failed > 0) {
    rows.push(`<div class="muted-text">有 ${failed} 个测试未通过（当前为逐级提示第 1 级，点击「下一提示 · 查看位置」查看失败用例名）</div>`);
  } else {
    for (const item of event.cases || []) {
      const cls = item.passed ? 'tag tag-ok' : 'tag tag-err';
      const icon = item.passed ? '✓' : '✗';
      let extra = '';
      if (!item.passed && item.expected_output !== null && item.expected_output !== undefined) {
        extra = `<div class="muted-text">期望：${escapeHtml(item.expected_output || '空输出')} · 实际：${escapeHtml(item.actual_output || '空输出')}${item.runtime_error ? ` · 运行错误：${escapeHtml(item.runtime_error)}` : ''}</div>`;
      }
      rows.push(`<div class="stack-sm"><div class="row-inline"><span class="${cls}">${icon}</span><span>${escapeHtml(item.name || '测试用例')}</span></div>${extra}</div>`);
    }
  }
  return `<div class="surface-card stack-sm"><strong>${escapeHtml(head)}</strong>${rows.join('')}</div>`;
}

/** 严格基于服务端 stats_updated 渲染用量与耗时（不估算、不虚标“免费”）。 */
export function renderStatsHtml(stats) {
  if (!stats) {
    return '<div class="muted-text">等待本轮诊断完成。</div>';
  }
  const blocks = [];
  if (stats.timings) {
    const t = stats.timings;
    blocks.push(
      `<div class="telemetry-block">` +
        `<strong>本轮阶段耗时</strong>` +
        `<div>读取 ${t.input_ms} ms · 编译 ${t.compile_ms} ms · 分析与测试 ${t.analysis_ms} ms · 验证 ${t.verification_ms} ms · 渲染 ${t.report_ms} ms</div>` +
      `</div>`
    );
  }
  const hasCost = Number(stats.session_cost || 0) > 0 || Number(stats.history_cost || 0) > 0;
  blocks.push(
    `<div class="telemetry-block">` +
      `<strong>Token 与费用</strong>` +
      `<div>本会话：输入 ${Number(stats.session_input_tokens || 0)} / 输出 ${Number(stats.session_output_tokens || 0)}` +
      (hasCost ? ` · 费用 ${Number(stats.session_cost || 0).toFixed(6)}` : ' · 未计费或未设单价') +
      `</div>` +
      `<div>历史累计：${Number(stats.history_tokens || 0)} Token` +
      (Number(stats.history_cost || 0) > 0 ? ` · ${Number(stats.history_cost || 0).toFixed(6)}` : '') +
      `</div>` +
    `</div>`
  );
  for (const [idx, call] of (stats.model_calls || []).entries()) {
    const status = call.cancelled ? '已停止' : call.failed ? '失败' : '完成';
    blocks.push(
      `<div class="telemetry-block">` +
        `<strong>模型调用 #${idx + 1} · ${escapeHtml(call.model || '未指定')}（${status}）</strong>` +
        `<div>耗时 ${call.total_ms} ms${call.api_ttft_ms != null ? ` · 首字 ${call.api_ttft_ms} ms` : ''} · Token ${call.input_tokens}/${call.output_tokens}</div>` +
      `</div>`
    );
  }
  return blocks.join('');
}
