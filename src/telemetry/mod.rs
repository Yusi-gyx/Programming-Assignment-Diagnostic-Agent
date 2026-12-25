//! R6 Token 用量与成本统计
//!
//! 职责（开发计划第 10 步）：
//! - 精确统计每次 LLM 调用的输入 / 输出 token 数（直接取自 API 响应）
//! - 基于模型配置的价格实时换算成本
//! - 支持三级用量查询：单次调用、当前会话累计、历史累计（含按天聚合）
//! - 支持会话 / 总周期 / 日 / 周预算，达到预算时阻止后续调用
//! - 持久化使用读取-合并-原子替换，避免多会话并发覆写历史用量

use crate::agent::llm::LlmResponse;
use crate::config::model::ModelConfig;
use crate::error::{PadaError, Result};
use crate::storage::atomic_write;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

// ============================================================
// 成本换算与日期辅助
// ============================================================

/// 根据模型价格与 token 用量计算成本。
///
/// 价格单位：每百万 token（与 [`ModelConfig::input_price`] 一致）。
/// 返回值单位与价格单位相同（元或美元）。
pub fn calculate_cost(input_tokens: usize, output_tokens: usize, config: &ModelConfig) -> f64 {
    let input_cost = input_tokens as f64 * config.input_price / 1_000_000.0;
    let output_cost = output_tokens as f64 * config.output_price / 1_000_000.0;
    input_cost + output_cost
}

/// 将 Unix 秒转为 UTC 日期字符串 `YYYY-MM-DD`（纯整数 Howard Hinnant 算法）。
pub fn utc_date_from_unix_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ============================================================
// 单次用量记录
// ============================================================

/// 单次 LLM 调用的用量记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageRecord {
    /// 输入 token 数（取自 API 响应）
    pub input_tokens: usize,
    /// 输出 token 数（取自 API 响应）
    pub output_tokens: usize,
    /// 本次调用成本
    pub cost: f64,
    /// 使用的模型名
    pub model: String,
    /// 记录时间（Unix 时间戳，秒）
    pub timestamp: u64,
}

impl UsageRecord {
    /// 从 LLM 响应与模型配置构造一条用量记录。
    pub fn from_response(resp: &LlmResponse, config: &ModelConfig) -> Self {
        let cost = calculate_cost(resp.input_tokens, resp.output_tokens, config);
        Self {
            input_tokens: resp.input_tokens,
            output_tokens: resp.output_tokens,
            cost,
            model: resp.model.clone(),
            timestamp: now_unix_secs(),
        }
    }
}

// ============================================================
// 会话用量
// ============================================================

/// 当前会话的累计用量。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionUsage {
    /// 累计输入 token
    pub total_input_tokens: usize,
    /// 累计输出 token
    pub total_output_tokens: usize,
    /// 累计成本
    pub total_cost: f64,
    /// 逐条记录（供回放 / 审计）
    pub records: Vec<UsageRecord>,
}

impl SessionUsage {
    pub fn new() -> Self {
        Self {
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_cost: 0.0,
            records: Vec::new(),
        }
    }

    pub fn total_tokens(&self) -> usize {
        self.total_input_tokens + self.total_output_tokens
    }

    fn add(&mut self, record: UsageRecord) {
        self.total_input_tokens += record.input_tokens;
        self.total_output_tokens += record.output_tokens;
        self.total_cost += record.cost;
        self.records.push(record);
    }
}

impl Default for SessionUsage {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================
// 历史累计用量（持久化）
// ============================================================

/// 历史累计用量，持久化到 JSON 文件（含按 UTC 日期聚合表，支持日/周预算）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryTotal {
    /// 历史累计输入 token
    pub total_input_tokens: usize,
    /// 历史累计输出 token
    pub total_output_tokens: usize,
    /// 历史累计成本
    pub total_cost: f64,
    /// 按 UTC 日期（`YYYY-MM-DD`）记录的日累计总 token 数。
    #[serde(default)]
    pub daily_tokens: BTreeMap<String, usize>,
}

impl HistoryTotal {
    pub fn new() -> Self {
        Self {
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_cost: 0.0,
            daily_tokens: BTreeMap::new(),
        }
    }

    fn add_record(&mut self, record: &UsageRecord) {
        self.total_input_tokens += record.input_tokens;
        self.total_output_tokens += record.output_tokens;
        self.total_cost += record.cost;
        let date = utc_date_from_unix_secs(record.timestamp);
        *self.daily_tokens.entry(date).or_insert(0) += record.input_tokens + record.output_tokens;
    }
}

impl Default for HistoryTotal {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================
// 用量追踪器
// ============================================================

/// 用量追踪器，整合会话级、历史级、日/周窗口统计与预算控制。
pub struct UsageTracker {
    session: SessionUsage,
    history: HistoryTotal,
    session_budget: Option<usize>,
    period_budget: Option<usize>,
    daily_budget: Option<usize>,
    weekly_budget: Option<usize>,
    /// 已合并到历史累计的当前会话记录数，确保多次持久化不会重复计费。
    committed_records: usize,
}

impl Default for UsageTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageTracker {
    pub fn new() -> Self {
        Self {
            session: SessionUsage::new(),
            history: HistoryTotal::new(),
            session_budget: None,
            period_budget: None,
            daily_budget: None,
            weekly_budget: None,
            committed_records: 0,
        }
    }

    /// 设置会话 token 预算（总 token = 输入 + 输出）。
    pub fn set_session_budget(&mut self, tokens: usize) {
        self.session_budget = Some(tokens);
    }

    /// 设置总历史周期 token 预算。
    pub fn set_period_budget(&mut self, tokens: usize) {
        self.period_budget = Some(tokens);
    }

    /// 设置单日（UTC 自然日）token 预算。
    pub fn set_daily_budget(&mut self, tokens: usize) {
        self.daily_budget = Some(tokens);
    }

    /// 设置近 7 天滑动窗口 token 预算。
    pub fn set_weekly_budget(&mut self, tokens: usize) {
        self.weekly_budget = Some(tokens);
    }

    /// 从 `BudgetConfig` 应用默认预算（不覆盖已显式设置的 CLI 预算）。
    pub fn apply_budget_config(&mut self, config: &crate::config::model::BudgetConfig) {
        if self.session_budget.is_none() {
            self.session_budget = config.session_token_budget;
        }
        if self.period_budget.is_none() {
            self.period_budget = config.period_token_budget;
        }
        if self.daily_budget.is_none() {
            self.daily_budget = config.daily_token_budget;
        }
        if self.weekly_budget.is_none() {
            self.weekly_budget = config.weekly_token_budget;
        }
    }

    /// 记录一次 LLM 调用的用量。
    pub fn record(&mut self, resp: &LlmResponse, config: &ModelConfig) {
        let record = UsageRecord::from_response(resp, config);
        self.session.add(record);
    }

    /// 指定时间戳所在 UTC 日已用总 token（历史 + 未提交会话）。
    pub fn tokens_on_day_at(&self, timestamp: u64) -> usize {
        let date = utc_date_from_unix_secs(timestamp);
        let committed = self.history.daily_tokens.get(&date).copied().unwrap_or(0);
        let uncommitted: usize = self.session.records[self.committed_records..]
            .iter()
            .filter(|record| utc_date_from_unix_secs(record.timestamp) == date)
            .map(|record| record.input_tokens + record.output_tokens)
            .sum();
        committed + uncommitted
    }

    /// 指定时间戳近 7 天（含当天）已用总 token（历史 + 未提交会话）。
    pub fn tokens_last_7_days_at(&self, timestamp: u64) -> usize {
        let mut total = 0usize;
        for offset_days in 0..7u64 {
            let day_ts = timestamp.saturating_sub(offset_days * 86_400);
            total += self.tokens_on_day_at(day_ts);
        }
        total
    }

    /// 检查是否仍在所有预算内（可以继续调用）。
    pub fn check_budget(&self) -> bool {
        self.check_budget_at(now_unix_secs())
    }

    pub fn check_budget_at(&self, timestamp: u64) -> bool {
        if let Some(budget) = self.session_budget
            && self.session.total_tokens() >= budget
        {
            return false;
        }
        if let Some(budget) = self.period_budget {
            let period_used = self.history.total_input_tokens
                + self.history.total_output_tokens
                + self.uncommitted_session_tokens();
            if period_used >= budget {
                return false;
            }
        }
        if let Some(budget) = self.daily_budget
            && self.tokens_on_day_at(timestamp) >= budget
        {
            return false;
        }
        if let Some(budget) = self.weekly_budget
            && self.tokens_last_7_days_at(timestamp) >= budget
        {
            return false;
        }
        true
    }

    pub fn session(&self) -> &SessionUsage {
        &self.session
    }

    pub fn history(&self) -> &HistoryTotal {
        &self.history
    }

    /// 将当前会话尚未提交的用量合并到历史累计。
    pub fn merge_session_to_history(&mut self) {
        for record in &self.session.records[self.committed_records..] {
            self.history.add_record(record);
        }
        self.committed_records = self.session.records.len();
    }

    /// 从 JSON 文件加载历史累计。
    pub fn load_history(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| PadaError::Config(format!("读取历史用量失败: {}", e)))?;
        let history: HistoryTotal = serde_json::from_str(&content)
            .map_err(|e| PadaError::Parse(format!("解析历史用量 JSON 失败: {}", e)))?;
        Ok(Self {
            session: SessionUsage::new(),
            history,
            session_budget: None,
            period_budget: None,
            daily_budget: None,
            weekly_budget: None,
            committed_records: 0,
        })
    }

    /// 将历史累计原子保存为 JSON 文件。
    pub fn save_history(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(&self.history)
            .map_err(|e| PadaError::Parse(format!("序列化历史用量失败: {}", e)))?;
        atomic_write(path, json.as_bytes())
            .map_err(|e| PadaError::Config(format!("写入历史用量失败: {}", e)))?;
        Ok(())
    }

    /// 读取磁盘最新历史并增量合并本会话未提交记录，随后原子写入。
    ///
    /// 可安全重复调用（幂等），且多会话并发持久化不会覆盖彼此的增量。
    pub fn persist(&mut self, path: &Path) -> Result<()> {
        let pending = &self.session.records[self.committed_records..];
        if pending.is_empty() && path.is_file() {
            return Ok(());
        }
        let mut base = if path.is_file() {
            std::fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<HistoryTotal>(&text).ok())
                .unwrap_or_else(|| self.history.clone())
        } else {
            self.history.clone()
        };
        for record in pending {
            base.add_record(record);
        }
        self.history = base;
        self.committed_records = self.session.records.len();
        self.save_history(path)
    }

    fn uncommitted_session_tokens(&self) -> usize {
        self.session.records[self.committed_records..]
            .iter()
            .map(|record| record.input_tokens + record.output_tokens)
            .sum()
    }

    /// 生成人类可读的用量摘要。
    pub fn summary(&self) -> String {
        let now = now_unix_secs();
        let mut s = String::new();
        s.push_str("┌─ Token 用量 ──────────────────────────\n");
        s.push_str(&format!(
            "│ 本次会话  输入 {} / 输出 {} / 合计 {} / 成本 {:.6}\n",
            self.session.total_input_tokens,
            self.session.total_output_tokens,
            self.session.total_tokens(),
            self.session.total_cost
        ));
        s.push_str(&format!(
            "│ 历史累计  输入 {} / 输出 {} / 合计 {} / 成本 {:.6}\n",
            self.history.total_input_tokens,
            self.history.total_output_tokens,
            self.history.total_input_tokens + self.history.total_output_tokens,
            self.history.total_cost
        ));
        if let Some(budget) = self.session_budget {
            s.push_str(&format!(
                "│ 会话预算  总额 {} / 已用 {} / 剩余 {}\n",
                budget,
                self.session.total_tokens(),
                budget.saturating_sub(self.session.total_tokens())
            ));
        }
        if let Some(budget) = self.period_budget {
            let used = self.history.total_input_tokens
                + self.history.total_output_tokens
                + self.uncommitted_session_tokens();
            s.push_str(&format!(
                "│ 周期预算  总额 {} / 已用 {} / 剩余 {}\n",
                budget,
                used,
                budget.saturating_sub(used)
            ));
        }
        if let Some(budget) = self.daily_budget {
            let used = self.tokens_on_day_at(now);
            s.push_str(&format!(
                "│ 日预算    总额 {} / 今日已用 {} / 剩余 {}\n",
                budget,
                used,
                budget.saturating_sub(used)
            ));
        }
        if let Some(budget) = self.weekly_budget {
            let used = self.tokens_last_7_days_at(now);
            s.push_str(&format!(
                "│ 周预算    总额 {} / 近7日已用 {} / 剩余 {}\n",
                budget,
                used,
                budget.saturating_sub(used)
            ));
        }
        s.push_str("└──────────────────────────────────────\n");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_date_conversion_handles_epoch_and_leap_day() {
        assert_eq!(utc_date_from_unix_secs(0), "1970-01-01");
        assert_eq!(utc_date_from_unix_secs(1_709_164_800), "2024-02-29");
        assert_eq!(utc_date_from_unix_secs(1_709_251_200), "2024-03-01");
    }

    #[test]
    fn concurrent_persists_merge_without_clobbering() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.json");
        let config = ModelConfig::local("m", 8192);
        let resp = LlmResponse {
            content: "ok".into(),
            input_tokens: 100,
            output_tokens: 50,
            model: "m".into(),
            details: Default::default(),
            timings: Default::default(),
        };

        let mut a = UsageTracker::new();
        let mut b = UsageTracker::new();
        a.record(&resp, &config);
        a.persist(&path).unwrap();

        b.record(&resp, &config);
        b.persist(&path).unwrap();

        let loaded = UsageTracker::load_history(&path).unwrap();
        assert_eq!(loaded.history().total_input_tokens, 200);
        assert_eq!(loaded.history().total_output_tokens, 100);
    }

    #[test]
    fn daily_and_weekly_budgets_enforce_window_limits() {
        let mut tracker = UsageTracker::new();
        tracker.set_daily_budget(200);
        tracker.set_weekly_budget(300);
        let config = ModelConfig::local("m", 8192);
        let resp = LlmResponse {
            content: "ok".into(),
            input_tokens: 120,
            output_tokens: 80,
            model: "m".into(),
            details: Default::default(),
            timings: Default::default(),
        };
        assert!(tracker.check_budget());
        tracker.record(&resp, &config);
        assert!(!tracker.check_budget());
    }
}
