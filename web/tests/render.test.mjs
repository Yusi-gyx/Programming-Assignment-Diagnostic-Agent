import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {
  escapeHtml,
  formatOutputValueHtml,
  matchContinueLearning,
  nextStepAction,
  renderDiffHtml,
  renderHintStepperHtml,
  renderIssueReadingHtml,
  renderReportReadyHtml,
  renderTestSummaryHtml,
  safeUrl,
} from '../js/render.js';
import { classifyDroppedItem, isDesktopApp, pickNativePath } from '../js/desktop.js';

test('escapeHtml and safeUrl prevent XSS and javascript: URLs', () => {
  assert.equal(escapeHtml('<script>alert(1)</script>'), '&lt;script&gt;alert(1)&lt;/script&gt;');
  assert.equal(safeUrl('javascript:alert(1)'), '#');
  assert.equal(safeUrl('https://doc.rust-lang.org/book/'), 'https://doc.rust-lang.org/book/');
});

test('renderReportReadyHtml renders both compile and logic error cards with strict disclosure and zero inline style', () => {
  const html = renderReportReadyHtml({
    hint_level: 1,
    disclosure: 'progressive',
    is_empty: false,
    compile_entries: [
      {
        category: '编译错误',
        hint_level: 1,
        location: null,
        code: null,
        message: null,
        knowledge_points: [],
        hint: '这是一个编译错误',
        references: [],
      },
    ],
    test_entries: [
      {
        category: '逻辑错误',
        hint_level: 1,
        name: null,
        expected_output: null,
        actual_output: null,
        runtime_error: null,
        knowledge_points: [],
        hint: '这是一个逻辑错误（测试未通过）',
        references: [],
      },
    ],
  });
  assert.match(html, /data-kind="compile"/);
  assert.match(html, /data-kind="logic"/);
  assert.match(html, /这是一个编译错误/);
  assert.doesNotMatch(html, /style=/);
});

test('renderIssueReadingHtml enforces Level 1-5 disclosure boundaries and renders self-check & empty output', () => {
  const l3 = renderIssueReadingHtml({
    kind: 'compile',
    hintLevel: 3,
    disclosure: 'progressive',
    entry: {
      category: '编译错误',
      hint_level: 3,
      location: 'main.rs:4:20',
      source_line: 4,
      source_snippet: 'println!("{}", name);',
      code: 'E0382',
      message: 'RAW COMPILER ERROR SHOULD NOT SHOW AT L3',
      knowledge_points: ['所有权 / Move'],
      self_check_question: '哪一步把这个值交给了新的所有者？',
      hint: 'String 的值被移动后不能继续使用。',
    },
  });
  assert.match(l3, /E0382/);
  assert.match(l3, /想一想/);
  assert.match(l3, /哪一步把这个值交给了新的所有者？/);
  assert.doesNotMatch(l3, /RAW COMPILER ERROR SHOULD NOT SHOW AT L3/);

  const l4Logic = renderIssueReadingHtml({
    kind: 'test',
    hintLevel: 4,
    disclosure: 'progressive',
    entry: {
      category: '逻辑错误',
      hint_level: 4,
      name: 'empty_list',
      runtime_location: 'main.py:2',
      runtime_source_line: 2,
      runtime_source_snippet: 'print(10 // values[1])',
      runtime_exception: 'ZeroDivisionError',
      input: '0\n',
      expected_output: '0',
      actual_output: '',
      trace_guide: {
        boundary_checks: ['检查空输入时的分支条件。'],
        output_diff_hint: '实际输出为空，检查是否遗漏打印语句。',
        trace_steps: ['写入输入', '手推循环变量', '定位首次分歧'],
      },
      hint: '核对空列表分支。',
    },
  });
  assert.match(l4Logic, /ZeroDivisionError/);
  assert.match(l4Logic, /main\.py:2/);
  assert.match(l4Logic, /code-strip/);
  assert.match(l4Logic, /测试输入/);
  assert.match(l4Logic, /期望输出/);
  assert.match(l4Logic, /空输出/);
  assert.match(l4Logic, /差异观察/);
  assert.match(l4Logic, /手推追踪步骤/);
  assert.doesNotMatch(l4Logic, /style=/);
});

test('renderHintStepperHtml, nextStepAction, renderDiffHtml, and formatOutputValueHtml match design spec', () => {
  const stepper = renderHintStepperHtml(3);
  assert.match(stepper, /提示 3 \/ 5 · 知识点/);
  assert.equal(nextStepAction(1).label, '下一提示 · 查看位置 →');
  assert.equal(nextStepAction(3).label, '下一提示 · 修改方向 →');
  assert.equal(nextStepAction(5).cmd, '/recheck');

  const diff = renderDiffHtml('- let t = name;\n+ let t = &name;\n');
  assert.match(diff, /diff-line del/);
  assert.match(diff, /diff-line add/);
  assert.match(formatOutputValueHtml(''), /空输出/);
});

test('matchContinueLearning isolates languages and matches by knowledge point key or error code', () => {
  const topics = [
    { id: 'rust-own', language: 'Rust', knowledge_point: 'Rust:Ownership', error_codes: ['E0382'] },
    { id: 'py-syn', language: 'Python', knowledge_point: 'Python:Syntax', error_codes: [] },
  ];
  const drills = [
    { id: 'd-rust', language: 'Rust', knowledge_point: 'Rust:Ownership' },
    { id: 'd-c', language: 'C', knowledge_point: 'C:Pointers' },
  ];
  const hit = matchContinueLearning({
    language: 'Rust',
    knowledgePointKeys: ['Rust:Ownership'],
    errorCode: 'E0382',
    topics,
    drills,
  });
  assert.equal(hit.matchedLessons.length, 1);
  assert.equal(hit.matchedLessons[0].id, 'rust-own');
  assert.equal(hit.matchedDrills.length, 1);
  assert.equal(hit.matchedDrills[0].id, 'd-rust');

  const pyNoRust = matchContinueLearning({
    language: 'Python',
    knowledgePointKeys: ['Rust:Ownership'],
    topics,
    drills,
  });
  assert.equal(pyNoRust.matchedLessons.length, 0);
  assert.equal(pyNoRust.matchedDrills.length, 0);
});

test('renderTestSummaryHtml respects Level 1 hidden failure names', () => {
  const html = renderTestSummaryHtml({
    total: 3,
    passed: 1,
    cases: [
      { name: null, passed: true },
      { name: null, passed: false },
      { name: null, passed: false },
    ],
  });
  assert.match(html, /有 2 个测试未通过/);
  assert.match(html, /下一提示 · 查看位置/);
});

test('all web frontend HTML/JS files avoid inline style attributes for strict CSP', () => {
  const files = [
    'web/index.html',
    'web/js/app.js',
    'web/js/desktop.js',
    'web/js/render.js',
    'web/js/diagnose.js',
    'web/js/notebook.js',
    'web/js/learn.js',
    'web/js/practice.js',
    'web/js/kb.js',
    'web/js/history.js',
    'web/js/progress.js',
    'web/js/config.js',
  ];
  for (const file of files) {
    const content = fs.readFileSync(file, 'utf8');
    assert.doesNotMatch(content, /\bstyle="/, `${file} contains inline style= attribute`);
  }
});

test('desktop bridge safely falls back in non-Tauri browser and classifies dropped paths', async () => {
  assert.equal(isDesktopApp(), false);
  assert.equal(await pickNativePath({ allowDirectory: true }), null);

  assert.deepEqual(classifyDroppedItem({ path: '/hw/problem.md', is_dir: false }), {
    role: 'problem',
    path: '/hw/problem.md',
  });
  assert.deepEqual(classifyDroppedItem({ path: 'C:\\hw\\tests.json', is_dir: false }), {
    role: 'tests',
    path: 'C:\\hw\\tests.json',
  });
  assert.deepEqual(classifyDroppedItem({ path: 'C:\\hw\\main.cpp', is_dir: false }), {
    role: 'code',
    path: 'C:\\hw\\main.cpp',
  });
  assert.deepEqual(classifyDroppedItem({ path: '/hw/my_cargo_proj', is_dir: true }), {
    role: 'project',
    path: '/hw/my_cargo_proj',
  });
});
