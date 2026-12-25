// 04 设置独立页：分组展示「模型配置」「工具链」「预算」「外观（主题与代码字号）」。

import { escapeHtml } from './render.js';

export function createSettingsController(container, ctx) {
  let snapshot = null;
  let editingOriginal = null;

  async function loadConfig() {
    ctx.setBreadcrumb('设置');
    try {
      snapshot = await ctx.apiFetch('/api/config');
      render();
    } catch (err) {
      container.innerHTML = `<div class="notice-box err">读取配置失败：${escapeHtml(err.message)}</div>`;
    }
  }

  function render() {
    if (!snapshot) return;
    const profiles = snapshot.profiles || [];
    const tc = snapshot.toolchain || {};
    const bg = snapshot.budget || {};
    const theme = ctx.getTheme();
    const codeSize = ctx.getCodeSize();

    const profileCards =
      profiles
        .map(
          (p) => `
          <div class="surface-card stack-sm">
            <div class="row-between">
              <strong>${escapeHtml(p.name)}</strong>
              ${p.active ? '<span class="tag tag-ok">当前启用</span>' : ''}
            </div>
            <div class="muted-text mono">${escapeHtml(p.model_name)} · ${escapeHtml(p.endpoint)}</div>
            <div class="muted-text">API Key：${p.has_api_key ? '已配置' : '未设置'} · 上下文 ${p.context_length} · 推理 ${p.reasoning ? '开启' : '关闭'} · 单价 ${p.input_price}/${p.output_price}</div>
            <div class="row-inline">
              ${!p.active ? `<button type="button" class="btn btn-compact act-profile" data-name="${escapeHtml(p.name)}">启用</button>` : ''}
              <button type="button" class="btn btn-compact edit-profile" data-name="${escapeHtml(p.name)}">编辑</button>
              <button type="button" class="btn btn-compact btn-danger del-profile" data-name="${escapeHtml(p.name)}">删除</button>
            </div>
          </div>`
        )
        .join('') || '<div class="empty-block">尚未配置模型 Profile；离线编译、测试与基础提示不受影响。</div>';

    container.innerHTML = `
      <div class="settings-sections">
        <div>
          <h1 class="page-title">设置</h1>
          <p class="page-subtitle mono">${escapeHtml(snapshot.path || '~/.pada/config.toml')}</p>
        </div>

        <!-- 1. 模型配置 -->
        <section class="stack-md">
          <h2 class="section-title">模型配置</h2>
          <div class="settings-grid">
            <div class="stack-md">${profileCards}</div>

            <div class="surface-card stack-md">
              <strong id="profile-form-title">${editingOriginal ? `编辑 Profile：${escapeHtml(editingOriginal)}` : '新增模型 Profile'}</strong>
              <div class="row-inline">
                ${(snapshot.presets || [])
                  .map(
                    (pr) =>
                      `<button type="button" class="btn btn-compact preset-btn" data-preset="${escapeHtml(pr.id)}">预设：${escapeHtml(pr.name)}</button>`
                  )
                  .join('')}
              </div>
              <form id="profile-form" class="stack-md">
                <div class="field-group">
                  <label class="field-label" for="cfg-pname">配置名称</label>
                  <input id="cfg-pname" class="input-control" name="profile_name" required placeholder="deepseek / local">
                </div>
                <div class="field-group">
                  <label class="field-label" for="cfg-endpoint">API Endpoint</label>
                  <input id="cfg-endpoint" class="input-control mono" name="endpoint" required placeholder="https://api.deepseek.com/v1">
                </div>
                <div class="field-group">
                  <label class="field-label" for="cfg-key">API Key（留空保留原值；更换主机或端口时须重填或清空）</label>
                  <input id="cfg-key" class="input-control mono" type="password" name="api_key" placeholder="sk-...">
                </div>
                <label class="checkbox-item">
                  <input type="checkbox" name="clear_api_key">
                  <span>清空已保存的 API Key</span>
                </label>
                <div class="two-col-row">
                  <div class="field-group">
                    <label class="field-label" for="cfg-model">模型名称</label>
                    <input id="cfg-model" class="input-control mono" name="model_name" required placeholder="deepseek-chat">
                  </div>
                  <div class="field-group">
                    <label class="field-label" for="cfg-ctx">上下文长度</label>
                    <input id="cfg-ctx" class="input-control mono" type="number" name="context_length" value="32768" required>
                  </div>
                </div>
                <div class="two-col-row">
                  <div class="field-group">
                    <label class="field-label" for="cfg-ip">输入单价（每百万 Token）</label>
                    <input id="cfg-ip" class="input-control mono" type="number" step="0.01" name="input_price" value="0">
                  </div>
                  <div class="field-group">
                    <label class="field-label" for="cfg-op">输出单价（每百万 Token）</label>
                    <input id="cfg-op" class="input-control mono" type="number" step="0.01" name="output_price" value="0">
                  </div>
                </div>
                <div class="two-col-row">
                  <div class="field-group">
                    <label class="field-label" for="cfg-proto">思考协议</label>
                    <select id="cfg-proto" class="select-control" name="reasoning_protocol">
                      <option value="auto">auto</option>
                      <option value="deepseek">deepseek</option>
                      <option value="ollama">ollama</option>
                      <option value="enable_thinking">enable_thinking</option>
                      <option value="compatible">compatible</option>
                    </select>
                  </div>
                  <div class="field-group">
                    <span class="field-label">推理开关</span>
                    <label class="checkbox-item">
                      <input type="checkbox" name="reasoning">
                      <span>启用 Reasoning</span>
                    </label>
                  </div>
                </div>
                <label class="checkbox-item">
                  <input type="checkbox" name="activate" checked>
                  <span>保存后立即设为当前配置</span>
                </label>
                <div class="row-inline">
                  <button type="submit" class="btn btn-primary">保存配置</button>
                  ${editingOriginal ? '<button type="button" id="cancel-edit-profile" class="btn">取消编辑</button>' : ''}
                </div>
              </form>
            </div>
          </div>
        </section>

        <!-- 2. 工具链 & 3. 预算 -->
        <form id="settings-form" class="settings-grid">
          <section class="surface-card stack-md">
            <h2 class="section-title">工具链</h2>
            <div class="muted-text">留空时由 PADA 自动探测系统工具链；CLI 参数可按次覆盖。</div>
            <div class="two-col-row">
              <div class="field-group">
                <label class="field-label" for="tc-cc">C 编译器（cc）</label>
                <input id="tc-cc" class="input-control mono" name="cc" value="${escapeHtml(tc.cc || '')}" placeholder="自动探测">
              </div>
              <div class="field-group">
                <label class="field-label" for="tc-cxx">C++ 编译器（cxx）</label>
                <input id="tc-cxx" class="input-control mono" name="cxx" value="${escapeHtml(tc.cxx || '')}" placeholder="自动探测">
              </div>
            </div>
            <div class="two-col-row">
              <div class="field-group">
                <label class="field-label" for="tc-cstd">C 标准</label>
                <input id="tc-cstd" class="input-control mono" name="c_std" value="${escapeHtml(tc.c_std || '')}" placeholder="例如 c11 / c17">
              </div>
              <div class="field-group">
                <label class="field-label" for="tc-cppstd">C++ 标准</label>
                <input id="tc-cppstd" class="input-control mono" name="cpp_std" value="${escapeHtml(tc.cpp_std || '')}" placeholder="例如 c++17 / c++20">
              </div>
            </div>
            <div class="field-group">
              <label class="field-label" for="tc-py">Python 解释器</label>
              <input id="tc-py" class="input-control mono" name="python" value="${escapeHtml(tc.python || '')}" placeholder="python3">
            </div>
          </section>

          <section class="surface-card stack-md">
            <h2 class="section-title">预算</h2>
            <div class="muted-text">以下为服务端支持的全部 Token 预算上限，留空表示不限制。</div>
            <div class="two-col-row">
              <div class="field-group">
                <label class="field-label" for="bg-sess">单会话 Token 上限</label>
                <input id="bg-sess" class="input-control mono" type="number" min="1" name="session_token_budget" value="${bg.session_token_budget ?? ''}" placeholder="不限制">
              </div>
              <div class="field-group">
                <label class="field-label" for="bg-period">周期 Token 上限</label>
                <input id="bg-period" class="input-control mono" type="number" min="1" name="period_token_budget" value="${bg.period_token_budget ?? ''}" placeholder="不限制">
              </div>
            </div>
            <div class="two-col-row">
              <div class="field-group">
                <label class="field-label" for="bg-daily">每日 Token 上限（UTC）</label>
                <input id="bg-daily" class="input-control mono" type="number" min="1" name="daily_token_budget" value="${bg.daily_token_budget ?? ''}" placeholder="不限制">
              </div>
              <div class="field-group">
                <label class="field-label" for="bg-weekly">每周 Token 上限（7 日）</label>
                <input id="bg-weekly" class="input-control mono" type="number" min="1" name="weekly_token_budget" value="${bg.weekly_token_budget ?? ''}" placeholder="不限制">
              </div>
            </div>
            <div class="row-inline">
              <button type="submit" class="btn btn-primary">保存工具链与预算</button>
            </div>
          </section>
        </form>

        <!-- 4. 外观 -->
        <section class="surface-card stack-md">
          <h2 class="section-title">外观</h2>
          <div class="two-col-row">
            <div class="field-group">
              <span class="field-label">主题模式</span>
              <div class="segmented" role="group" aria-label="主题模式">
                <button type="button" class="segmented-btn ${theme === 'system' ? 'active' : ''}" data-set-theme="system">跟随系统</button>
                <button type="button" class="segmented-btn ${theme === 'light' ? 'active' : ''}" data-set-theme="light">浅色</button>
                <button type="button" class="segmented-btn ${theme === 'dark' ? 'active' : ''}" data-set-theme="dark">深色</button>
              </div>
            </div>
            <div class="field-group">
              <span class="field-label">代码字号（10–20 px）</span>
              <div class="row-inline">
                <button type="button" id="cfg-font-dec" class="btn btn-compact" aria-label="缩小代码字号">A−</button>
                <button type="button" id="cfg-font-reset" class="btn btn-compact mono" title="重置为 15px">${codeSize} px</button>
                <button type="button" id="cfg-font-inc" class="btn btn-compact" aria-label="放大代码字号">A+</button>
              </div>
            </div>
          </div>
        </section>
      </div>
    `;

    bindEvents();
  }

  function bindEvents() {
    container.querySelectorAll('.preset-btn').forEach((btn) => {
      btn.onclick = () => {
        const preset = (snapshot.presets || []).find((p) => p.id === btn.dataset.preset);
        if (!preset) return;
        editingOriginal = null;
        const form = container.querySelector('#profile-form');
        container.querySelector('#profile-form-title').textContent = `新增 Profile（${preset.name}）`;
        form.profile_name.value = preset.profile_name;
        form.endpoint.value = preset.endpoint;
        form.model_name.value = preset.model_name;
        form.context_length.value = preset.context_length;
        form.input_price.value = preset.input_price;
        form.output_price.value = preset.output_price;
        form.reasoning_protocol.value = preset.reasoning_protocol;
      };
    });

    container.querySelectorAll('.edit-profile').forEach((btn) => {
      btn.onclick = () => {
        const p = (snapshot.profiles || []).find((item) => item.name === btn.dataset.name);
        if (!p) return;
        editingOriginal = p.name;
        render();
        const form = container.querySelector('#profile-form');
        form.profile_name.value = p.name;
        form.endpoint.value = p.endpoint;
        form.api_key.value = '';
        form.clear_api_key.checked = false;
        form.model_name.value = p.model_name;
        form.context_length.value = p.context_length;
        form.input_price.value = p.input_price;
        form.output_price.value = p.output_price;
        form.reasoning.checked = !!p.reasoning;
        form.reasoning_protocol.value = p.reasoning_protocol || 'auto';
        form.activate.checked = !!p.active;
      };
    });

    const cancelEdit = container.querySelector('#cancel-edit-profile');
    if (cancelEdit) {
      cancelEdit.onclick = () => {
        editingOriginal = null;
        render();
      };
    }

    container.querySelectorAll('.act-profile').forEach((btn) => {
      btn.onclick = async () => {
        try {
          snapshot = await ctx.apiFetch('/api/config/activate', {
            method: 'POST',
            body: { profile_name: btn.dataset.name },
          });
          ctx.toast(`已启用配置「${btn.dataset.name}」`);
          render();
        } catch (err) {
          ctx.toast(err.message);
        }
      };
    });

    container.querySelectorAll('.del-profile').forEach((btn) => {
      btn.onclick = () => {
        ctx.openConfirmModal({
          triggerEl: btn,
          title: `删除模型配置「${btn.dataset.name}」`,
          body: '删除后不会影响正在运行中的会话，新建会话将不再使用该配置。',
          confirmLabel: '确认删除',
          danger: true,
          onConfirm: async () => {
            try {
              snapshot = await ctx.apiFetch('/api/config/profiles', {
                method: 'DELETE',
                body: { profile_name: btn.dataset.name },
              });
              if (editingOriginal === btn.dataset.name) editingOriginal = null;
              ctx.toast(`已删除配置「${btn.dataset.name}」`);
              render();
            } catch (err) {
              ctx.toast(err.message);
            }
          },
        });
      };
    });

    container.querySelector('#profile-form').onsubmit = async (e) => {
      e.preventDefault();
      const f = e.target;
      try {
        snapshot = await ctx.apiFetch('/api/config/profiles', {
          method: 'POST',
          body: {
            original_name: editingOriginal,
            profile_name: f.profile_name.value.trim(),
            endpoint: f.endpoint.value.trim(),
            api_key: f.api_key.value || null,
            clear_api_key: f.clear_api_key.checked,
            model_name: f.model_name.value.trim(),
            context_length: Number(f.context_length.value),
            reasoning: f.reasoning.checked,
            reasoning_protocol: f.reasoning_protocol.value,
            input_price: Number(f.input_price.value || 0),
            output_price: Number(f.output_price.value || 0),
            activate: f.activate.checked,
          },
        });
        editingOriginal = null;
        ctx.toast('模型配置已保存');
        render();
      } catch (err) {
        ctx.toast(`保存失败：${err.message}`);
      }
    };

    container.querySelector('#settings-form').onsubmit = async (e) => {
      e.preventDefault();
      const f = e.target;
      const optStr = (v) => (v.trim() ? v.trim() : null);
      const optNum = (v) => (v.trim() ? Number(v.trim()) : null);
      try {
        snapshot = await ctx.apiFetch('/api/config/settings', {
          method: 'POST',
          body: {
            toolchain: {
              cc: optStr(f.cc.value),
              cxx: optStr(f.cxx.value),
              python: optStr(f.python.value),
              c_std: optStr(f.c_std.value),
              cpp_std: optStr(f.cpp_std.value),
            },
            budget: {
              session_token_budget: optNum(f.session_token_budget.value),
              period_token_budget: optNum(f.period_token_budget.value),
              daily_token_budget: optNum(f.daily_token_budget.value),
              weekly_token_budget: optNum(f.weekly_token_budget.value),
            },
          },
        });
        ctx.toast('工具链与预算设置已保存');
        render();
      } catch (err) {
        ctx.toast(`保存失败：${err.message}`);
      }
    };

    container.querySelectorAll('[data-set-theme]').forEach((btn) => {
      btn.onclick = () => {
        ctx.setTheme(btn.dataset.setTheme);
        render();
      };
    });

    container.querySelector('#cfg-font-dec').onclick = () => {
      ctx.setCodeSize(ctx.getCodeSize() - 1);
      render();
    };
    container.querySelector('#cfg-font-reset').onclick = () => {
      ctx.setCodeSize(15);
      render();
    };
    container.querySelector('#cfg-font-inc').onclick = () => {
      ctx.setCodeSize(ctx.getCodeSize() + 1);
      render();
    };
  }

  return {
    onActivate: () => loadConfig(),
  };
}
