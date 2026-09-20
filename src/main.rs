//! PADA CLI：参数解析和交互入口；诊断逻辑由库模块完成。
use clap::{ArgGroup, Args, CommandFactory, Parser, Subcommand};
use pada::agent::dialogue::{DialogueSetup, dialogue_available, run_dialogue};
use pada::agent::export::{available_export_target, choose_export_target};
use pada::agent::interaction::{
    InteractiveCommand, command_suggestion, help_text, matching_commands, parse_command,
    reset_hint_for_new_tests,
};
use pada::agent::llm::{LlmClient, ModelTaskKind};
use pada::agent::model_task::{ModelTaskOutcome, run_recorded_model_task};
use pada::agent::progress::{
    ProgressReporter, SilentProgress, StepChoice, StepController, parse_step_choice,
};
use pada::agent::solution::{SolutionHintService, StreamedReportEntries};
use pada::agent::test_analysis::TestKnowledgeMapper;
use pada::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use pada::analysis::classifier::classify_test_result;
use pada::analysis::diff::DiagnosisSnapshot;
use pada::analysis::hint::{
    generate_compile_hint, generate_test_result_hint, hint_level_as_number, hint_level_from_number,
    next_hint_level,
};
use pada::config::effort::{EffortMode, EffortPolicy, EffortSignals};
use pada::config::wizard::WizardOutcome;
use pada::history::{
    AgentDecision, LlmExchange, Session, SessionContext, SessionStep, StepBuilder, ToolCall,
};
use pada::models::{Assignment, HintLevel};
use pada::report::{DiagnosticReport, TestReportEntry, format_test_run};
use pada::storage::{DataStore, StoredSession};
use pada::telemetry::UsageTracker;
use pada::tools::process::SandboxMode;
use pada::tools::runner::TestCase;
#[cfg(unix)]
use std::io::Read;
use std::io::{self, BufRead as _, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use unicode_width::UnicodeWidthStr;

const DEFAULT_COMPILE_TIMEOUT_SECS: u64 = 120;
const DEFAULT_RUN_TIMEOUT_SECS: u64 = 10;
const DEFAULT_COMPILE_MEMORY_MIB: u64 = 4096;
const DEFAULT_RUN_MEMORY_MIB: u64 = 256;
const DEFAULT_PROCESS_LIMIT: u64 = 64;
const DEFAULT_MAX_OUTPUT_KIB: usize = 1024;

#[derive(Default)]
struct DiagnosticTimings {
    input_ms: u128,
    compile_ms: u128,
    analysis_ms: u128,
    verification_ms: u128,
    report_ms: u128,
}

#[derive(Parser)]
#[command(
    name = "pada",
    version,
    about = "多语言编程作业诊断 Agent（Rust / C / C++ / Python）"
)]
struct Cli {
    /// 用户数据根目录（默认 ~/.pada，也可通过 PADA_HOME 设置）
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// 运行前切换工作目录
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    cd: Option<PathBuf>,
    /// 内部界面适配：在管道模式下保持交互工作流
    #[arg(long, global = true, hide = true)]
    force_interactive: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Commands {
    /// 诊断学生代码；终端中默认进入多轮导师模式
    #[command(visible_alias = "run")]
    Diagnose(DiagnoseArgs),
    /// 非交互诊断；输出报告后退出，适合脚本和 CI
    Exec(DiagnoseArgs),
    /// 列出最近自动保存的会话并继续其中一个
    Resume {
        /// 会话序号（列表中的 1-20）或会话 ID；省略时在终端中交互选择
        session: Option<String>,
        /// 跳过选择器，恢复最近保存的会话
        #[arg(long, conflicts_with = "session")]
        last: bool,
        /// 打印一次诊断后退出，适合脚本和 CI
        #[arg(short = 'p', long = "print", alias = "no-interactive")]
        no_interactive: bool,
        /// 覆盖历史会话保存的思考模式
        #[arg(long)]
        effort: Option<EffortMode>,
    },
    /// 查看自动会话列表或单个会话的执行轨迹
    History {
        /// 会话序号、会话 ID 或会话 JSON 路径；省略时只列出会话
        session: Option<String>,
        /// 显示完整输入、工具输出和模型请求/响应
        #[arg(long)]
        full: bool,
    },
    /// 直接输出会话中保存的诊断报告，不重新编译或运行测试
    Replay {
        /// 会话序号、会话 ID 或会话 JSON 路径
        session: String,
    },
    /// 配置或切换模型 profile
    Config,
    /// 检查各语言工具链、沙箱和本地配置
    Doctor,
    /// 管理本地官方知识库（status / sync / search）
    Kb {
        #[command(subcommand)]
        command: KbCommand,
    },
    /// 启动本地 Web 界面
    Web {
        /// Web 服务监听地址；默认仅本机可访问
        #[arg(long, default_value = "127.0.0.1:7878")]
        bind: std::net::SocketAddr,
        /// 明确允许监听非回环地址（Web 界面不提供身份认证）
        #[arg(long)]
        allow_remote: bool,
    },
}

/// `pada kb` 子命令。
#[derive(Subcommand)]
enum KbCommand {
    /// 查看知识库来源、版本与块数
    Status,
    /// 显式同步指定来源（默认 rust-official）；普通诊断不会联网
    Sync {
        /// 来源 ID；当前支持 rust-official
        source: Option<String>,
    },
    /// 本地检索知识库
    Search {
        /// 检索文本或 rustc 错误码（如 E0382）
        query: String,
    },
}

#[derive(Args)]
#[command(group(ArgGroup::new("submission").required(true).args(["code", "project"])))]
struct DiagnoseArgs {
    #[arg(long)]
    problem: PathBuf,
    #[arg(long)]
    code: Option<PathBuf>,
    #[arg(long)]
    project: Option<PathBuf>,
    /// 诊断语言：auto（默认，按扩展名/清单确定性识别）、rust、c、cpp、python
    #[arg(long, default_value = "auto")]
    language: String,
    /// Python 项目的入口文件（相对项目根目录或绝对路径）
    #[arg(long, requires = "project")]
    entry: Option<PathBuf>,
    /// Cargo 二进制目标或 CMake 可执行目标的名称
    #[arg(long, requires = "project")]
    target: Option<String>,
    /// Cargo 项目运行外部 stdin/stdout 测试时选择的二进制目标
    #[arg(long, requires = "project", conflicts_with = "target")]
    bin: Option<String>,
    /// C 编译器路径；默认依次探测 clang、gcc
    #[arg(long)]
    cc: Option<PathBuf>,
    /// C++ 编译器路径；默认依次探测 clang++、g++
    #[arg(long)]
    cxx: Option<PathBuf>,
    /// Python 解释器路径；默认探测 python3
    #[arg(long)]
    python: Option<PathBuf>,
    /// C 语言标准（如 c11、c17）
    #[arg(long)]
    c_std: Option<String>,
    /// C++ 语言标准（如 c++17、c++20）
    #[arg(long)]
    cpp_std: Option<String>,
    /// 要求运行项目原生测试（Python 为 pytest；Cargo 与 CMake 默认在项目中运行）
    #[arg(long)]
    native_tests: bool,
    /// 每个 rustc/cargo 子进程的超时秒数
    #[arg(long, default_value_t = DEFAULT_COMPILE_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..))]
    compile_timeout: u64,
    /// 每个外部 stdin/stdout 测试用例的超时秒数
    #[arg(long, default_value_t = DEFAULT_RUN_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..))]
    run_timeout: u64,
    /// 学生代码沙箱：auto/required/off；auto 在不支持时警告并回退
    #[arg(long, default_value_t = SandboxMode::Auto)]
    sandbox: SandboxMode,
    /// rustc/cargo 子进程内存上限（MiB）
    #[arg(long, default_value_t = DEFAULT_COMPILE_MEMORY_MIB, value_parser = clap::value_parser!(u64).range(64..))]
    compile_memory_mib: u64,
    /// 学生程序内存上限（MiB）
    #[arg(long, default_value_t = DEFAULT_RUN_MEMORY_MIB, value_parser = clap::value_parser!(u64).range(16..))]
    run_memory_mib: u64,
    /// 单个学生程序可使用的最大进程数
    #[arg(long, default_value_t = DEFAULT_PROCESS_LIMIT, value_parser = clap::value_parser!(u64).range(1..))]
    process_limit: u64,
    /// stdout/stderr 每个流最多保留的 KiB
    #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_KIB, value_parser = clap::value_parser!(usize))]
    max_output_kib: usize,
    /// JSON 测试用例文件（name/input/expected_output 数组）
    #[arg(long, visible_alias = "test")]
    tests: Option<PathBuf>,
    /// 使用配置的模型自动生成边界测试
    #[arg(long)]
    generate_tests: bool,
    #[arg(long, default_value = "1", value_parser = clap::value_parser!(u8).range(1..=5))]
    hint: u8,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    budget: Option<usize>,
    /// 跨会话累计 Token 预算
    #[arg(long)]
    period_budget: Option<usize>,
    /// Agent 思考模式：auto/low/medium/high/xhigh/max
    #[arg(long, default_value_t = EffortMode::Medium)]
    effort: EffortMode,
    #[arg(long)]
    report: Option<PathBuf>,
    #[arg(long)]
    history: Option<PathBuf>,
    #[arg(long)]
    save: Option<PathBuf>,
    /// V2 学习画像文件；不存在时自动创建
    #[arg(long)]
    memory: Option<PathBuf>,
    /// 引导式逐步执行，显示阶段说明并支持连续执行或安全取消
    #[arg(long)]
    step: bool,
    /// 即使在终端中也打印一次诊断后退出
    #[arg(short = 'p', long = "print", alias = "no-interactive")]
    no_interactive: bool,
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        if matches!(error, pada::error::PadaError::Cancelled) {
            eprintln!("已取消诊断，子进程已停止。可使用 pada resume 重新打开历史会话。");
            return;
        }
        if io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
            eprintln!("\x1b[31;1m操作失败: {error}\x1b[0m");
        } else {
            eprintln!("操作失败: {error}");
        }
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> pada::error::Result<()> {
    if let Some(directory) = cli.cd.as_deref() {
        std::env::set_current_dir(directory).map_err(|error| {
            pada::error::PadaError::FileNotFound(format!("{}: {error}", directory.display()))
        })?;
    }
    let force_interactive = cli.force_interactive;
    let store = DataStore::discover(cli.data_dir)?;
    match cli.command {
        Some(Commands::Diagnose(args)) => run_diagnose_args(args, false, force_interactive, &store),
        Some(Commands::Exec(args)) => run_diagnose_args(args, true, false, &store),
        Some(Commands::Resume {
            session,
            last,
            no_interactive,
            effort,
        }) => run_resume(
            &store,
            session.as_deref(),
            last,
            no_interactive,
            effort,
            force_interactive,
        ),
        Some(Commands::History { session, full }) => run_history(&store, session.as_deref(), full),
        Some(Commands::Replay { session }) => run_replay(&store, &session),
        Some(Commands::Config) => run_config(&store),
        Some(Commands::Doctor) => run_doctor(&store),
        Some(Commands::Kb { command }) => run_kb(command, &store),
        Some(Commands::Web { bind, allow_remote }) => pada::web::serve(pada::web::WebOptions {
            bind,
            allow_remote,
            executable: std::env::current_exe()?,
            data_dir: store.root().to_path_buf(),
            working_directory: std::env::current_dir()?,
        }),
        None if io::stdin().is_terminal() || force_interactive => run_startup(&store),
        None => {
            Cli::command().print_help()?;
            println!();
            Ok(())
        }
    }
}

fn run_diagnose_args(
    args: DiagnoseArgs,
    force_print: bool,
    force_interactive: bool,
    store: &DataStore,
) -> pada::error::Result<()> {
    run_diagnose(
        DiagnoseOptions {
            problem: args.problem,
            code: args.code,
            project: args.project,
            language: args.language,
            entry: args.entry,
            target: args.target,
            bin: args.bin,
            cc: args.cc,
            cxx: args.cxx,
            python: args.python,
            c_std: args.c_std,
            cpp_std: args.cpp_std,
            native_tests: args.native_tests,
            compile_timeout: args.compile_timeout,
            run_timeout: args.run_timeout,
            sandbox: args.sandbox,
            compile_memory_mib: args.compile_memory_mib,
            run_memory_mib: args.run_memory_mib,
            process_limit: args.process_limit,
            max_output_kib: args.max_output_kib,
            tests: args.tests,
            generate_tests: args.generate_tests,
            hint: args.hint,
            profile: args.profile,
            budget: args.budget,
            period_budget: args.period_budget,
            effort: args.effort,
            report: args.report,
            history: args.history,
            save: args.save,
            config: None,
            memory: args.memory,
            step: args.step,
            interactive: (io::stdin().is_terminal() || force_interactive)
                && !force_print
                && !args.no_interactive,
        },
        store,
    )
}

struct DiagnoseOptions {
    problem: PathBuf,
    code: Option<PathBuf>,
    project: Option<PathBuf>,
    language: String,
    entry: Option<PathBuf>,
    target: Option<String>,
    bin: Option<String>,
    cc: Option<PathBuf>,
    cxx: Option<PathBuf>,
    python: Option<PathBuf>,
    c_std: Option<String>,
    cpp_std: Option<String>,
    native_tests: bool,
    compile_timeout: u64,
    run_timeout: u64,
    sandbox: SandboxMode,
    compile_memory_mib: u64,
    run_memory_mib: u64,
    process_limit: u64,
    max_output_kib: usize,
    tests: Option<PathBuf>,
    generate_tests: bool,
    hint: u8,
    profile: Option<String>,
    budget: Option<usize>,
    period_budget: Option<usize>,
    effort: EffortMode,
    report: Option<PathBuf>,
    history: Option<PathBuf>,
    save: Option<PathBuf>,
    config: Option<PathBuf>,
    memory: Option<PathBuf>,
    step: bool,
    interactive: bool,
}

fn run_startup(store: &DataStore) -> pada::error::Result<()> {
    let colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    println!(
        "╭─ {} ──────────────────────────────────────╮\n\
         │ 多语言作业诊断 · 证据优先 · 分层提示 │\n\
         ╰────────────────────────────────────────────╯",
        style("PADA", "1;36", colored)
    );
    println!("工作目录  {}", std::env::current_dir()?.display());
    println!("输入两个路径开始诊断，Ctrl+D 退出。\n");

    let Some(problem) = startup_path("题目文件")? else {
        return Ok(());
    };
    let Some(submission) = startup_path("源码文件或项目目录")? else {
        return Ok(());
    };
    let submission = absolute_path(&submission)?;
    let (code, project) = if submission.is_dir()
        || submission.file_name().and_then(|name| name.to_str()) == Some("Cargo.toml")
        || submission.file_name().and_then(|name| name.to_str()) == Some("CMakeLists.txt")
    {
        (None, Some(submission))
    } else {
        (Some(submission), None)
    };

    run_diagnose(
        DiagnoseOptions {
            problem,
            code,
            project,
            language: "auto".into(),
            entry: None,
            target: None,
            bin: None,
            cc: None,
            cxx: None,
            python: None,
            c_std: None,
            cpp_std: None,
            native_tests: false,
            compile_timeout: DEFAULT_COMPILE_TIMEOUT_SECS,
            run_timeout: DEFAULT_RUN_TIMEOUT_SECS,
            sandbox: SandboxMode::Auto,
            compile_memory_mib: DEFAULT_COMPILE_MEMORY_MIB,
            run_memory_mib: DEFAULT_RUN_MEMORY_MIB,
            process_limit: DEFAULT_PROCESS_LIMIT,
            max_output_kib: DEFAULT_MAX_OUTPUT_KIB,
            tests: None,
            generate_tests: false,
            hint: 1,
            profile: None,
            budget: None,
            period_budget: None,
            effort: EffortMode::Medium,
            report: None,
            history: None,
            save: None,
            config: None,
            memory: None,
            step: false,
            interactive: true,
        },
        store,
    )
}

fn startup_path(label: &str) -> pada::error::Result<Option<PathBuf>> {
    print!("{label} › ");
    io::stdout().flush()?;
    let mut value = String::new();
    if io::stdin().read_line(&mut value)? == 0 {
        println!();
        return Ok(None);
    }
    let value = value.trim();
    if value.is_empty() {
        return Err(pada::error::PadaError::Parse(format!("{label}不能为空")));
    }
    Ok(Some(PathBuf::from(value)))
}

fn run_config(store: &DataStore) -> pada::error::Result<()> {
    let path = store.config_path();
    let active = if path.is_file() {
        pada::config::model::Config::load(&path)
            .ok()
            .map(|config| config.active_profile)
    } else {
        None
    };
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    pada::config::wizard::run_config_wizard_for_profile(
        &mut reader,
        &mut writer,
        &path,
        active.as_deref(),
    )?;
    Ok(())
}

/// 取命令 --version 输出的第一行，避免多行许可文本刷屏。
fn command_version_first_line(command: &std::path::Path) -> String {
    std::process::Command::new(command)
        .arg("--version")
        .output()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap_or_default()
}

fn run_doctor(store: &DataStore) -> pada::error::Result<()> {
    println!("PADA 环境检查（按语言检查对应工具链）\n");
    // 每种语言至少一个可用工具链即可继续；具体缺失项以警告列出。
    let mut any_language = false;
    for tool in ["rustc", "cargo"] {
        match std::process::Command::new(tool).arg("--version").output() {
            Ok(output) if output.status.success() => {
                let version = String::from_utf8_lossy(&output.stdout);
                println!("✓ {tool:<8} {}", version.trim());
                any_language = true;
            }
            _ => println!("✗ {tool:<8} 未找到或无法运行（Rust 诊断需要 rustc/cargo）"),
        }
    }
    if let Some(cc) = pada::tools::native::detect_native_compiler(pada::language::Language::C) {
        println!(
            "✓ {:<8} {}（C 诊断）",
            "cc",
            command_version_first_line(&cc)
        );
        any_language = true;
    } else {
        println!("✗ {:<8} 未找到 Clang/GCC（C/C++ 诊断需要其一）", "cc");
    }
    if let Some(cxx) = pada::tools::native::detect_native_compiler(pada::language::Language::Cpp) {
        println!(
            "✓ {:<8} {}（C++ 诊断）",
            "cxx",
            command_version_first_line(&cxx)
        );
        any_language = true;
    } else {
        println!("✗ {:<8} 未找到 Clang++/G++（C++ 诊断需要其一）", "cxx");
    }
    match std::process::Command::new("cmake")
        .arg("--version")
        .output()
    {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout);
            println!(
                "✓ {:<8} {}（CMake 项目诊断）",
                "cmake",
                version.lines().next().unwrap_or("")
            );
        }
        _ => println!("! {:<8} CMake 不可用；C/C++ 多文件项目诊断需要它", "cmake"),
    }
    if let Some(python) = pada::tools::python::detect_python_interpreter() {
        println!(
            "✓ {:<8} {}（Python 诊断）",
            "python",
            command_version_first_line(&python)
        );
        any_language = true;
    } else {
        println!("✗ {:<8} 未找到 python3（Python 诊断需要它）", "python");
    }
    match std::process::Command::new("bwrap")
        .arg("--version")
        .output()
    {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout);
            println!("✓ sandbox  {}", version.trim());
        }
        _ => println!("! sandbox  bubblewrap 不可用；auto 模式会退回资源限制"),
    }
    println!(
        "{} config   {}",
        if store.config_path().is_file() {
            "✓"
        } else {
            "!"
        },
        if store.config_path().is_file() {
            store.config_path().display().to_string()
        } else {
            format!(
                "未配置（运行 pada config）；预期位置 {}",
                store.config_path().display()
            )
        }
    );
    println!("✓ data     {}", store.root().display());
    if !any_language {
        return Err(pada::error::PadaError::Config(
            "没有任何可用语言工具链；请安装 rustc/cargo、Clang/GCC 或 python3 后重试".into(),
        ));
    }
    Ok(())
}

fn run_diagnose(mut options: DiagnoseOptions, store: &DataStore) -> pada::error::Result<()> {
    let reading_started = std::time::Instant::now();
    if options.max_output_kib == 0 {
        return Err(pada::error::PadaError::Config(
            "--max-output-kib 必须大于 0".into(),
        ));
    }
    if options.history.is_some() {
        options.hint = 1;
        options.generate_tests = false;
        eprintln!("恢复会话从 hint 1 开始；需要模型提示时请主动输入 hint 3/4/5 或 case。");
    }
    options.problem = absolute_path(&options.problem)?;
    options.code = options.code.as_deref().map(absolute_path).transpose()?;
    options.project = options.project.as_deref().map(absolute_path).transpose()?;
    options.tests = options.tests.as_deref().map(absolute_path).transpose()?;
    options.config = options.config.as_deref().map(absolute_path).transpose()?;
    options.config = store.resolve_config_path(options.config.as_deref());
    options.memory = options.memory.as_deref().map(absolute_path).transpose()?;
    if let Some(requested) = options.save.as_deref() {
        options.save = Some(if options.interactive {
            let stdin = io::stdin();
            let mut reader = stdin.lock();
            let stdout = io::stdout();
            let mut writer = stdout.lock();
            choose_export_target(store, requested, &mut reader, &mut writer)?
        } else {
            available_export_target(store, requested)?
        });
    }
    let description = std::fs::read_to_string(&options.problem).map_err(|e| {
        pada::error::PadaError::FileNotFound(format!("{}: {e}", options.problem.display()))
    })?;
    let mut assignment = Assignment {
        title: options
            .problem
            .file_stem()
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名题目".into()),
        description,
    };
    let mut level = hint_level_from_number(options.hint).expect("clap 已校验提示等级");
    let mut requested_effort = options.effort;
    let mut effective_policy = requested_effort.initial_policy();
    eprintln!("思考模式：{}", effective_policy.summary());
    if options.generate_tests && !effective_policy.run_tests {
        return Err(pada::error::PadaError::Config(
            "--generate-tests 在 low 模式下不会执行生成的测试；请使用 --effort medium 或更高模式"
                .into(),
        ));
    }
    let mut model_config = load_profile(options.config.as_deref(), options.profile.as_deref())?;
    if let Some((name, config)) = &model_config {
        eprintln!("模型配置: {name}");
        eprintln!(
            "Reasoning={}: {}",
            config.reasoning,
            config.reasoning_notice()
        );
    }
    let mut session = match options.history.as_deref() {
        Some(path) => {
            let value = Session::load(path)?;
            eprintln!(
                "已加载历史会话：{}（题目：{}）",
                value.display_title(),
                value.problem_path_text()
            );
            value
        }
        None => Session::new(&assignment.title),
    };
    session.set_context(SessionContext {
        problem: options.problem.clone(),
        code: options.code.clone(),
        project: options.project.clone(),
        language: Some(options.language.clone()),
        entry: options.entry.clone(),
        target: options.target.clone(),
        bin: options.bin.clone(),
        cc: options.cc.clone(),
        cxx: options.cxx.clone(),
        python: options.python.clone(),
        c_std: options.c_std.clone(),
        cpp_std: options.cpp_std.clone(),
        native_tests: Some(options.native_tests),
        compile_timeout_secs: Some(options.compile_timeout),
        run_timeout_secs: Some(options.run_timeout),
        sandbox: options.sandbox,
        compile_memory_mib: Some(options.compile_memory_mib),
        run_memory_mib: Some(options.run_memory_mib),
        process_limit: Some(options.process_limit),
        max_output_kib: Some(options.max_output_kib),
        tests: options.tests.clone(),
        config: options.config.clone(),
        profile: options.profile.clone(),
        memory: options.memory.clone(),
        hint: options.hint,
        budget: options.budget,
        period_budget: options.period_budget,
        generate_tests: options.generate_tests,
        effort: requested_effort,
    });
    session.add_step(
        StepBuilder::new(session.step_count())
            .user_input(&assignment.description)
            .decision(AgentDecision::new("reading_input", "读取题目与提交路径"))
            .build(),
    );
    let usage_history_path = store.usage_history_path();
    let mut tracker = if usage_history_path.is_file() {
        UsageTracker::load_history(&usage_history_path)?
    } else {
        UsageTracker::new()
    };
    assignment.description = pada::agent::context::compact_rules(&assignment.description);
    if let Some(budget) = options.budget {
        tracker.set_session_budget(budget);
    }
    if let Some(budget) = options.period_budget {
        tracker.set_period_budget(budget);
    }
    let mut tests = options
        .tests
        .as_deref()
        .map(load_tests)
        .transpose()?
        .unwrap_or_default();
    let memory_path = options
        .memory
        .clone()
        .unwrap_or_else(|| store.learning_profile_path());
    let mut knowledge = match Some(memory_path.as_path()) {
        Some(path) if path.exists() => pada::memory::KnowledgeProfile::load(path)?,
        _ => pada::memory::KnowledgeProfile::default(),
    };
    eprintln!("学习画像: {}", memory_path.display());
    let language = pada::language::resolve_language_arg(&options.language)?;
    let target = SubmissionTarget::detect(
        options.code.as_deref(),
        options.project.as_deref(),
        language,
        options.entry.as_deref(),
        options.bin.as_deref().or(options.target.as_deref()),
    )?;
    let engine = DiagnosticEngine::try_new(DiagnosisRequest {
        target: target.clone(),
        limits: ExecutionLimits {
            sandbox: options.sandbox,
            compile_timeout_secs: options.compile_timeout,
            run_timeout_secs: options.run_timeout,
            compile_memory_bytes: Some(options.compile_memory_mib.saturating_mul(1024 * 1024)),
            run_memory_bytes: Some(options.run_memory_mib.saturating_mul(1024 * 1024)),
            process_limit: Some(options.process_limit),
            max_output_bytes: options.max_output_kib.saturating_mul(1024),
        },
        toolchain: pada::languages::ToolchainOverrides {
            cc: options.cc.clone(),
            cxx: options.cxx.clone(),
            python: options.python.clone(),
            c_std: options.c_std.clone(),
            cpp_std: options.cpp_std.clone(),
            run_pytest: options.native_tests,
        },
    })?;
    eprintln!(
        "诊断语言：{}（提交：{}）",
        engine.language(),
        match &target {
            pada::agent::workflow::SubmissionTarget::SingleFile { path, .. } => {
                format!("单文件 {}", path.display())
            }
            pada::agent::workflow::SubmissionTarget::CargoProject { root, .. } => {
                format!("Cargo 项目 {}", root.display())
            }
            pada::agent::workflow::SubmissionTarget::CMakeProject { root, .. } => {
                format!("CMake 项目 {}", root.display())
            }
            pada::agent::workflow::SubmissionTarget::PythonProject { root, entry } => {
                format!("Python 项目 {}（入口 {}）", root.display(), entry.display())
            }
        }
    );
    let mut solution_hints = SolutionHintService::with_effort(
        model_config.as_ref().map(|(_, config)| config.clone()),
        effective_policy,
    );
    let mut test_mapper = TestKnowledgeMapper::with_effort(
        model_config.as_ref().map(|(_, config)| config.clone()),
        effective_policy,
    )
    .with_language(engine.language());
    let mut stepper = StepController::new(options.step, options.interactive);
    if stepper.is_active() {
        println!(
            "\n┌─ 逐步执行模式 ─────────────────────────┐\n\
             │ 每一步都会说明即将执行的操作和用途。 │\n\
             │ Enter/c: 执行  a: 本轮全部执行       │\n\
             │ h: 查看说明  q: 安全取消             │\n\
             └──────────────────────────────────────┘"
        );
    } else if stepper.requested_without_terminal() {
        eprintln!("--step 需要交互式终端；当前按连续模式执行。 ");
    }
    stepper.begin_round(3 + usize::from(options.generate_tests));
    // Keep a resumable checkpoint even if compilation or generation is cancelled.
    store.save_auto_session(&session)?;
    let input_ms = reading_started.elapsed().as_millis();
    let mut llm_step_start = session.step_count();
    if options.generate_tests {
        let (_, config) = model_config.as_ref().ok_or_else(|| {
            pada::error::PadaError::Config(
                "--generate-tests 需要模型配置；请先在导师模式运行 config".into(),
            )
        })?;
        if !tracker.check_budget() {
            return Err(pada::error::PadaError::Llm(
                "Token 预算已用尽，未生成测试".into(),
            ));
        }
        if !step_gate(
            &mut stepper,
            "生成边界测试",
            "调用当前模型，根据题目生成额外边界输入；这一步会消耗 Token。",
            &mut session,
        )? {
            return Ok(());
        }
        let profile_summary = knowledge.prompt_summary_at(pada::memory::now_timestamp());
        let messages = pada::tools::test_gen::build_prompt_with_profile_for_language(
            &assignment,
            &profile_summary,
            engine.language(),
        );
        let outcome = run_recorded_model_task(
            Arc::new(LlmClient::with_effort(config.clone(), effective_policy)),
            &messages,
            options.interactive,
            ModelTaskKind::TestGeneration,
            &mut session,
            |_| {},
        );
        store.save_auto_session(&session)?;
        let response = match outcome {
            ModelTaskOutcome::Completed(result) => result?,
            ModelTaskOutcome::Cancelled => return Err(pada::error::PadaError::Cancelled),
        };
        tracker.record(&response, config);
        session.record_usage(pada::telemetry::UsageRecord::from_response(
            &response, config,
        ));
        tracker.persist(&usage_history_path)?;
        session.add_step(
            StepBuilder::new(session.step_count())
                .llm_exchange(LlmExchange {
                    messages,
                    response: response.clone(),
                    usage: Some(pada::telemetry::UsageRecord::from_response(
                        &response, config,
                    )),
                })
                .decision(AgentDecision::new(
                    "test_case_generation",
                    "生成边界测试并记录模型耗时与用量",
                ))
                .build(),
        );
        store.save_auto_session(&session)?;
        response.ensure_complete()?;
        tests.extend(pada::tools::test_gen::parse_test_cases(&response.content)?);
        eprintln!("已生成 {} 个边界测试。", tests.len());
    }

    eprintln!(
        "执行保护：sandbox={}，编译内存={} MiB，运行内存={} MiB，进程≤{}，单流输出≤{} KiB",
        options.sandbox,
        options.compile_memory_mib,
        options.run_memory_mib,
        options.process_limit,
        options.max_output_kib
    );

    let mut first_round = true;
    let mut persistence_announced = false;
    let mut previous_snapshot: Option<DiagnosisSnapshot> = None;
    let mut compare_next_round = false;
    'diagnosis: loop {
        if first_round {
            first_round = false;
        } else {
            stepper.begin_round(3);
        }
        let source_context = engine.source_context()?;
        let discovery_policy = requested_effort.initial_policy();
        let mut timings = DiagnosticTimings {
            input_ms,
            ..Default::default()
        };
        let submission_key = stable_evidence_key(&source_context);
        let test_suite_key = stable_evidence_key(
            &serde_json::to_string(&tests)
                .map_err(|error| pada::error::PadaError::Parse(error.to_string()))?,
        );
        if !step_gate(
            &mut stepper,
            "编译提交",
            format!(
                "使用 {} 工具链检查提交，并在需要测试时产出可执行调用。",
                engine.language()
            ),
            &mut session,
        )? {
            return Ok(());
        }
        // Persistent stage lines do not overwrite streamed model output or timing logs.
        let progress: Box<dyn ProgressReporter> = Box::new(SilentProgress);
        eprintln!(
            "{}",
            stage_line(1, "编译检查", "输入 q / cancel / exit 可停止")
        );
        progress.start(3, "诊断");
        progress.tick(1, "正在编译");
        let compile_started = std::time::Instant::now();
        let compiled = engine.compile(!tests.is_empty())?;
        let output = &compiled.output;
        timings.compile_ms = compile_started.elapsed().as_millis();
        session.add_step(
            StepBuilder::new(session.step_count())
                .tool_call(ToolCall::new(
                    format!("{}_check", engine.language().to_string().to_lowercase()),
                    serde_json::json!({
                        "language": engine.language().to_string(),
                        "target": options.code.as_ref().or(options.project.as_ref()),
                        "bin": options.bin,
                        "timeout_secs": options.compile_timeout,
                        "build_binary": !tests.is_empty(),
                    })
                    .to_string(),
                    format!(
                        "success={}, elapsed_ms={}",
                        output.success, timings.compile_ms
                    ),
                ))
                .build(),
        );
        if stepper.is_active() {
            println!(
                "  ✓ 编译阶段完成：{}",
                if output.success {
                    "编译通过"
                } else {
                    "发现编译错误"
                }
            );
        }
        if !step_gate(
            &mut stepper,
            "分析错误并运行测试",
            if tests.is_empty() && options.project.is_none() {
                "解析编译器证据并映射知识点；当前没有外部测试用例。".into()
            } else if !discovery_policy.run_tests {
                format!(
                    "思考模式 {} 将跳过测试（外部用例 {} 个），只分析编译器证据。",
                    requested_effort,
                    tests.len()
                )
            } else if options.project.is_some() && tests.is_empty() {
                format!("解析编译器证据并运行 {} 项目原生测试。", engine.language())
            } else if options.project.is_some() {
                format!(
                    "解析编译器证据，运行 {} 项目原生测试及 {} 个外部 stdin/stdout 用例。",
                    engine.language(),
                    tests.len()
                )
            } else if model_config.is_some() {
                format!(
                    "解析编译器证据并运行 {} 个测试；失败用例会调用模型映射知识点并消耗 Token。",
                    tests.len()
                )
            } else {
                format!(
                    "解析编译器证据；编译成功后运行 {} 个测试，并分析失败用例。",
                    tests.len()
                )
            },
            &mut session,
        )? {
            return Ok(());
        }
        progress.tick(2, "正在分析错误与测试");
        eprintln!("{}", stage_line(2, "分析错误与测试", "正在收集确定性证据"));
        let analysis_started = std::time::Instant::now();
        let compile_analysis = engine.analyze_compile(output)?;
        let diags = &compile_analysis.diagnostics;
        let classified = &compile_analysis.classified;
        let timestamp = pada::memory::now_timestamp();
        for point in classified
            .iter()
            .flat_map(|d| d.knowledge_points.iter())
            .copied()
        {
            knowledge.record_diagnostic_once(
                point,
                false,
                format!("{submission_key}:{point:?}:failed"),
                timestamp,
            );
        }
        let mut report = engine.build_compile_report(&compile_analysis, level);
        // Rust 诊断完成知识点映射后，从本地知识库检索官方资料推荐。
        // 知识库不存在时基础诊断照常工作，并提示初始化方法。
        let kb = pada::kb::KbStore::new(store.root().join("kb"));
        let references_level = matches!(
            level,
            HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
        );
        if !compile_analysis.diagnostics.is_empty() {
            let kb_status = kb.status()?;
            if kb_status.synced && references_level {
                for entry in &mut report.compile_entries {
                    let query = pada::kb::KbQuery {
                        language: engine.language(),
                        error_code: entry.diag.code.clone(),
                        knowledge_points: entry.classified.knowledge_points.clone(),
                        text: Some(entry.diag.message.clone()),
                    };
                    let hits = kb.search(&query)?;
                    entry.references = hits
                        .iter()
                        .map(|hit| pada::report::KbRecommendation {
                            title: hit.title.clone(),
                            section: hit.section.clone(),
                            url: hit.url.clone(),
                            reason: hit.reason.clone(),
                            source_name: hit.source_name.clone(),
                            version: hit.version.clone(),
                        })
                        .collect();
                    // 历史轨迹记录检索查询与命中文档 ID / 评分，不复制整份文档。
                    if !hits.is_empty() {
                        session.add_step(
                            StepBuilder::new(session.step_count())
                                .tool_call(ToolCall::new(
                                    "kb_search",
                                    serde_json::json!({
                                        "language": engine.language().to_string(),
                                        "error_code": entry.diag.code,
                                        "knowledge_points": entry
                                            .classified
                                            .knowledge_points
                                            .iter()
                                            .map(|point| point.label())
                                            .collect::<Vec<_>>(),
                                        "message": entry.diag.message,
                                    })
                                    .to_string(),
                                    serde_json::json!({
                                        "hits": hits
                                            .iter()
                                            .map(|hit| serde_json::json!({
                                                "doc_id": hit.doc_id,
                                                "score": hit.score,
                                                "url": hit.url,
                                                "version": hit.version,
                                            }))
                                            .collect::<Vec<_>>()
                                    })
                                    .to_string(),
                                ))
                                .decision(AgentDecision::new(
                                    "knowledge_base",
                                    "从本地官方知识库检索与当前诊断相关的资料并校验来源",
                                ))
                                .build(),
                        );
                    }
                }
            } else if engine.language() == pada::language::Language::Rust && references_level {
                eprintln!(
                    "提示：Rust 官方知识库尚未同步；运行 `pada kb sync rust-official` 后，\
                     Level 3 及以上提示会附带官方资料推荐。"
                );
            }
        }
        let mut test_results = None;
        if output.success
            && (!tests.is_empty() || options.project.is_some())
            && !discovery_policy.run_tests
        {
            if options.project.is_some() {
                eprintln!(
                    "思考模式 {} 已跳过 {} 项目原生测试和 {} 个外部测试；使用 effort medium 或更高模式可执行测试。",
                    requested_effort,
                    engine.language(),
                    tests.len()
                );
            } else {
                eprintln!(
                    "思考模式 {} 已跳过 {} 个测试；使用 effort medium 或更高模式可执行测试。",
                    requested_effort,
                    tests.len()
                );
            }
        } else if output.success
            && discovery_policy.run_tests
            && (!tests.is_empty() || options.project.is_some())
        {
            if options.project.is_some() {
                eprintln!("正在运行 {} 项目原生测试…", engine.language());
            }
            let execution = engine.run_tests(&compiled, &tests, |current, total, test| {
                eprintln!("正在运行外部测试 {current}/{total}：{}", test.name);
            })?;
            if options.project.is_some() {
                eprintln!(
                    "{} 项目原生测试完成：{}/{} 通过。",
                    engine.language(),
                    execution.native_passed,
                    execution.native_total
                );
            }
            let results = execution.results;
            session.add_step(
                StepBuilder::new(session.step_count())
                    .tool_call(ToolCall::new(
                        "test_suite",
                        serde_json::json!({
                            "project": options.project,
                            "external_cases": tests,
                            "run_timeout_secs": options.run_timeout,
                        })
                        .to_string(),
                        serde_json::to_string(&results)
                            .map_err(|error| pada::error::PadaError::Parse(error.to_string()))?,
                    ))
                    .decision(AgentDecision::new(
                        "testing",
                        "运行项目原生测试和/或外部 stdin/stdout 用例并保存逐项结果",
                    ))
                    .build(),
            );
            let passed = results.iter().filter(|result| result.passed).count();
            report.set_test_run(results.len(), passed);
            print!(
                "{}",
                format_test_run(
                    &results,
                    io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
                )
            );
            test_results = Some(results);
        }

        let failed_tests = test_results
            .as_ref()
            .map(|results| results.iter().filter(|result| !result.passed).count())
            .unwrap_or(0);
        let has_runtime_error = test_results
            .as_ref()
            .is_some_and(|results| results.iter().any(|result| result.runtime_error.is_some()));
        let resolved_policy = requested_effort.resolve(EffortSignals {
            error_count: diags.len(),
            file_count: pada::agent::context::source_file_count(&source_context),
            failed_tests,
            has_runtime_error,
            source_bytes: source_context.len(),
        });
        if requested_effort == EffortMode::Auto || resolved_policy != effective_policy {
            eprintln!(
                "思考模式解析：{} → {}",
                requested_effort,
                resolved_policy.summary()
            );
        }
        if resolved_policy != effective_policy {
            effective_policy = resolved_policy;
            solution_hints = SolutionHintService::with_effort(
                model_config.as_ref().map(|(_, config)| config.clone()),
                effective_policy,
            );
            test_mapper = TestKnowledgeMapper::with_effort(
                model_config.as_ref().map(|(_, config)| config.clone()),
                effective_policy,
            )
            .with_language(engine.language());
        }
        if let Some(results) = test_results.as_ref() {
            let failures = results
                .iter()
                .filter(|result| !result.passed)
                .cloned()
                .collect::<Vec<_>>();
            let mapping = if matches!(level, HintLevel::Category | HintLevel::Location) {
                Ok(failures.iter().map(classify_test_result).collect())
            } else {
                test_mapper.map_failures(
                    &assignment,
                    &source_context,
                    &failures,
                    &mut tracker,
                    &mut session,
                )
            };
            let mapped = match mapping {
                Ok(mapped) => mapped,
                Err(pada::error::PadaError::Cancelled) => {
                    tracker.persist(&usage_history_path)?;
                    store.save_auto_session(&session)?;
                    return Err(pada::error::PadaError::Cancelled);
                }
                Err(error) => {
                    eprintln!("测试知识点映射失败，将保留基础分类: {error}");
                    failures.iter().map(classify_test_result).collect()
                }
            };
            let mut mapped_points = std::collections::HashSet::new();
            for (result, classified) in failures.into_iter().zip(mapped) {
                let hint = generate_test_result_hint(&result, &classified, level);
                mapped_points.extend(classified.knowledge_points.iter().copied());
                report.add_test(TestReportEntry {
                    result,
                    classified,
                    hint,
                });
            }
            for point in mapped_points {
                knowledge.record_diagnostic_once(
                    point,
                    false,
                    format!("{submission_key}:{test_suite_key}:test:{point:?}:failed"),
                    timestamp,
                );
            }
        }
        let snapshot = DiagnosisSnapshot::capture(&report, test_results.as_deref());
        if compare_next_round && let Some(previous) = previous_snapshot.as_ref() {
            let changes = previous.compare(&snapshot);
            session.add_step(
                StepBuilder::new(session.step_count())
                    .tool_call(ToolCall::new(
                        "diagnostic_diff",
                        "previous_round -> current_round",
                        changes.to_text(),
                    ))
                    .decision(AgentDecision::new(
                        "recheck_diff",
                        "使用错误码、消息、文件和测试名称比较前后两轮确定性证据",
                    ))
                    .build(),
            );
            report.set_changes(changes);
        }
        previous_snapshot = Some(snapshot);
        compare_next_round = false;
        timings.analysis_ms = analysis_started.elapsed().as_millis();
        let verification_started = Instant::now();
        let verification = engine.verify(
            &tests,
            output,
            test_results.as_deref(),
            effective_policy,
            |pass, total| eprintln!("正在进行二次验证 {pass}/{total}…"),
        )?;
        for outcome in verification {
            let consistent = outcome.compile_consistent && outcome.tests_consistent;
            session.add_step(
                StepBuilder::new(session.step_count())
                    .tool_call(ToolCall::new(
                        "secondary_verification",
                        format!("effort={}, pass={}", effective_policy.mode, outcome.pass),
                        format!(
                            "compile_consistent={}, tests_consistent={}",
                            outcome.compile_consistent, outcome.tests_consistent
                        ),
                    ))
                    .decision(AgentDecision::new(
                        "verification",
                        if consistent {
                            "重复编译与测试结果一致"
                        } else {
                            "重复执行结果不一致，提示用户检查非确定性行为"
                        },
                    ))
                    .build(),
            );
            if !consistent {
                eprintln!("⚠ 二次验证结果不一致；程序可能依赖时间、随机数或外部状态。");
            }
        }
        timings.verification_ms = verification_started.elapsed().as_millis();
        let issue_count = report.compile_entries.len() + report.test_entries.len();
        if stepper.is_active() {
            println!(
                "  ✓ 分析阶段完成：{} 个编译问题，{} 个失败用例",
                report.compile_entries.len(),
                report.test_entries.len()
            );
        }
        if !step_gate(
            &mut stepper,
            "生成诊断报告",
            if matches!(
                level,
                HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
            ) && model_config.is_some()
            {
                format!(
                    "整理 {issue_count} 个问题，并调用模型增强 Level {} 提示。",
                    hint_level_as_number(level)
                )
            } else {
                format!("按当前提示等级整理 {issue_count} 个问题及相应提示。")
            },
            &mut session,
        )? {
            return Ok(());
        }
        progress.tick(3, "正在生成报告");
        eprintln!("{}", stage_line(3, "生成诊断报告", "正在整理最终输出"));
        // 模型调用使用独立的静态状态标志，避免与动态进度条相互覆盖。
        progress.finish("基础诊断完成");
        print_report_heading(level);
        let streamed = solution_hints.enrich(
            &mut report,
            &assignment,
            &source_context,
            &knowledge,
            &mut tracker,
            &mut session,
            options.interactive,
        );
        let report_started = Instant::now();
        output_report(&report, options.report.as_deref(), store, &streamed)?;
        println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        timings.report_ms = report_started.elapsed().as_millis();
        session.add_step(
            StepBuilder::new(session.step_count())
                .tool_call(ToolCall::new(
                    "diagnostic_report",
                    format!("hint={}", hint_level_as_number(level)),
                    report.to_text(),
                ))
                .decision(AgentDecision::new(
                    "reporting",
                    format!(
                        "使用 {} 思考策略生成 Level {} 提示，共 {} 个问题",
                        effective_policy.mode,
                        hint_level_as_number(level),
                        report.compile_entries.len() + report.test_entries.len()
                    ),
                ))
                .build(),
        );
        maybe_export(
            &session,
            options.save.as_deref(),
            store,
            !persistence_announced,
        );
        knowledge.save(&memory_path)?;
        tracker.persist(&usage_history_path)?;
        let auto_path = store.save_auto_session(&session)?;
        print_diagnostic_statistics(&timings, &session.steps[llm_step_start..]);
        if !persistence_announced {
            eprintln!("会话已保存：{}", auto_path.display());
            persistence_announced = true;
        }
        if !options.interactive {
            break 'diagnosis;
        }
        println!(
            "\n╭─ 导师会话 ──────────────────────────────────\n\
             │ Hint {}/5 · effort {} · model {}\n\
             │ 直接输入问题，或输入 / 查看会话命令\n\
             ╰──────────────────────────────────────────────",
            hint_level_as_number(level),
            requested_effort,
            model_config
                .as_ref()
                .map(|(name, _)| name.as_str())
                .unwrap_or("未配置")
        );
        'tutor: loop {
            let action = interaction(
                &mut level,
                &mut report,
                &mut session,
                &mut tracker,
                options.save.as_deref(),
                &mut knowledge,
                &memory_path,
                store,
                options.config.as_deref(),
                model_config.as_ref().map(|(name, _)| name.as_str()),
                &options.problem,
                &assignment,
                &source_context,
                &mut solution_hints,
                &test_mapper,
                model_config.as_ref().map(|(_, config)| config),
                true,
                options.interactive,
                &mut requested_effort,
                effective_policy,
                &usage_history_path,
            );
            tracker.persist(&usage_history_path)?;
            store.save_auto_session(&session)?;
            let action = action?;
            // Interactive hint/case calls print their own trailing statistics.
            llm_step_start = session.step_count();
            if let Some(context) = &mut session.context {
                context.hint = hint_level_as_number(level);
            }
            knowledge.save(&memory_path)?;
            store.save_auto_session(&session)?;
            match action {
                LoopAction::Recheck => {
                    compare_next_round = true;
                    continue 'diagnosis;
                }
                LoopAction::UseTests { path, cases } => {
                    reset_hint_for_new_tests(&mut level);
                    tests = cases;
                    options.tests = Some(path.clone());
                    if let Some(context) = &mut session.context {
                        context.tests = Some(path);
                        context.hint = 1;
                    }
                    store.save_auto_session(&session)?;
                    println!("测试文件已应用，将从 Hint 1 重新诊断。");
                    continue 'diagnosis;
                }
                LoopAction::ConfigurationChanged(outcome) => {
                    let (configured, should_rediagnose) = match outcome {
                        WizardOutcome::Activated(configured) => (Some(configured), true),
                        WizardOutcome::Deleted { active, .. } => (active, false),
                    };
                    if let Some(configured) = configured {
                        options.config = Some(configured.path.clone());
                        options.profile = Some(configured.profile_name.clone());
                        model_config = Some((configured.profile_name, configured.model.clone()));
                        solution_hints = SolutionHintService::with_effort(
                            Some(configured.model.clone()),
                            effective_policy,
                        );
                        test_mapper = TestKnowledgeMapper::with_effort(
                            Some(configured.model),
                            effective_policy,
                        )
                        .with_language(engine.language());
                    } else {
                        options.config = Some(
                            options
                                .config
                                .clone()
                                .unwrap_or_else(|| store.config_path()),
                        );
                        options.profile = None;
                        model_config = None;
                        solution_hints = SolutionHintService::with_effort(None, effective_policy);
                        test_mapper = TestKnowledgeMapper::with_effort(None, effective_policy)
                            .with_language(engine.language());
                    }
                    if let Some(context) = &mut session.context {
                        context.config = options.config.clone();
                        context.profile = options.profile.clone();
                    }
                    store.save_auto_session(&session)?;
                    if should_rediagnose {
                        continue 'diagnosis;
                    }
                    continue 'tutor;
                }
                LoopAction::Exit => break 'diagnosis,
            }
        }
    }
    tracker.persist(&usage_history_path)?;
    Ok(())
}

enum LoopAction {
    Recheck,
    UseTests { path: PathBuf, cases: Vec<TestCase> },
    ConfigurationChanged(WizardOutcome),
    Exit,
}

#[allow(clippy::too_many_arguments)]
fn interaction(
    level: &mut HintLevel,
    report_template: &mut DiagnosticReport,
    session: &mut Session,
    tracker: &mut UsageTracker,
    default_save: Option<&Path>,
    knowledge: &mut pada::memory::KnowledgeProfile,
    memory_path: &Path,
    store: &DataStore,
    config_path: Option<&Path>,
    active_profile_name: Option<&str>,
    problem_path: &Path,
    assignment: &Assignment,
    source_context: &str,
    solution_hints: &mut SolutionHintService,
    test_mapper: &TestKnowledgeMapper,
    model_config: Option<&pada::config::model::ModelConfig>,
    supports_external_tests: bool,
    interactive_input: bool,
    requested_effort: &mut EffortMode,
    current_policy: EffortPolicy,
    usage_history_path: &Path,
) -> pada::error::Result<LoopAction> {
    loop {
        // 保留稳定的纯文本前缀，便于屏幕阅读器、脚本和旧版本用户识别；
        // 会话上下文集中显示在进入导师模式时的状态栏中。
        let prompt = format!("pada[{}]> ", hint_level_as_number(*level));
        let line = match read_tutor_line(&prompt) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(LoopAction::Exit),
            // 终端瞬时状态（如 pty 切换）可能产生 IO 错误；保存会话后退出，
            // 而不是把整个程序当失败终止。
            Err(error) => {
                println!("⚠ 读取输入失败（{error}），会话已保存；可运行 pada resume 继续。");
                return Ok(LoopAction::Exit);
            }
        };
        let command = parse_command(&line);
        session.add_step(
            StepBuilder::new(session.step_count())
                .user_input(line.trim_end())
                .decision(AgentDecision::new(
                    "tutor_command",
                    format!("解析导师命令为 {command:?}"),
                ))
                .build(),
        );
        match command {
            InteractiveCommand::Next => {
                if let Some(next) = next_hint_level(*level) {
                    *level = next;
                    show_report_at_level(
                        report_template,
                        *level,
                        assignment,
                        source_context,
                        knowledge,
                        tracker,
                        session,
                        solution_hints,
                        test_mapper,
                    )?;
                } else {
                    println!("已经是最高提示等级。");
                }
            }
            InteractiveCommand::Hint(Some(n)) => match hint_level_from_number(n) {
                Some(next) => {
                    *level = next;
                    show_report_at_level(
                        report_template,
                        *level,
                        assignment,
                        source_context,
                        knowledge,
                        tracker,
                        session,
                        solution_hints,
                        test_mapper,
                    )?;
                }
                None => println!("提示等级必须是 1 到 5。"),
            },
            InteractiveCommand::Hint(None) => {
                println!("当前提示等级: {}", hint_level_as_number(*level))
            }
            InteractiveCommand::Show => show_report_at_level(
                report_template,
                *level,
                assignment,
                source_context,
                knowledge,
                tracker,
                session,
                solution_hints,
                test_mapper,
            )?,
            InteractiveCommand::Recheck => return Ok(LoopAction::Recheck),
            InteractiveCommand::Usage => println!("{}", tracker.summary()),
            InteractiveCommand::Status => {
                println!(
                    "会话      {}\n题目      {}\n提示      Level {}/5\n思考模式  {}（{}）\n模型      {}\n{}",
                    session.id,
                    assignment.title,
                    hint_level_as_number(*level),
                    requested_effort,
                    current_policy.summary(),
                    active_profile_name.unwrap_or("未配置"),
                    tracker.summary()
                );
            }
            InteractiveCommand::Effort(value) => match value {
                None => println!(
                    "当前会话模式：{}\n本轮生效策略：{}",
                    requested_effort,
                    current_policy.summary()
                ),
                Some(value) => match value.parse::<EffortMode>() {
                    Ok(mode) => {
                        *requested_effort = mode;
                        if let Some(context) = &mut session.context {
                            context.effort = mode;
                        }
                        store.save_auto_session(session)?;
                        println!("思考模式已切换为 {mode}，下次诊断生效。");
                    }
                    Err(error) => println!("{error}"),
                },
            },
            InteractiveCommand::Progress => {
                print!("{}", knowledge.summary_at(pada::memory::now_timestamp()))
            }
            InteractiveCommand::Feedback(understood) => {
                let timestamp = pada::memory::now_timestamp();
                let points: std::collections::HashSet<_> = report_template
                    .compile_entries
                    .iter()
                    .flat_map(|entry| entry.classified.knowledge_points.iter())
                    .chain(
                        report_template
                            .test_entries
                            .iter()
                            .flat_map(|entry| entry.classified.knowledge_points.iter()),
                    )
                    .copied()
                    .collect();
                if points.is_empty() {
                    println!("当前诊断没有可映射的知识点。");
                } else {
                    for point in points {
                        knowledge.record_feedback(point, understood, timestamp);
                    }
                    knowledge.save(memory_path)?;
                    println!("已记录反馈。");
                }
            }
            InteractiveCommand::Save(path) => {
                let target = path.as_deref().map(Path::new).or(default_save);
                match target {
                    Some(p) => {
                        let chosen = {
                            let stdin = io::stdin();
                            let mut reader = stdin.lock();
                            let stdout = io::stdout();
                            let mut writer = stdout.lock();
                            choose_export_target(store, p, &mut reader, &mut writer)?
                        };
                        let saved = store.export_session(&chosen, session)?;
                        println!("会话已导出: {}", saved.display());
                    }
                    None => println!(
                        "请使用 save <文件名> 导出；文件会统一保存到 {}。",
                        store.exported_sessions_dir().display()
                    ),
                }
            }
            InteractiveCommand::Ask(first_question) => {
                if !dialogue_available(*level) {
                    println!(
                        "ask 需要先查看 Level 3/4/5 提示；输入 hint 3 或 next 升级后再来追问。"
                    );
                    continue;
                }
                let Some(config) = model_config else {
                    println!("尚未配置模型；请先输入 config 完成配置。");
                    continue;
                };
                if !tracker.check_budget() {
                    println!("Token 预算已用尽，无法进入对话。");
                    continue;
                }
                let setup = DialogueSetup {
                    level: *level,
                    assignment,
                    source_context,
                    report: &*report_template,
                    profile_summary: knowledge.prompt_summary_at(pada::memory::now_timestamp()),
                    policy: current_policy,
                    model: Arc::new(LlmClient::with_effort(config.clone(), current_policy)),
                    model_config: config,
                    interactive: interactive_input,
                    first_question,
                };
                // 每次读取才短暂锁定 stdin；模型生成期间不持有锁，
                // 协作式取消线程仍可读取 q / cancel。
                let stdin = io::stdin();
                let mut input = || -> io::Result<Option<String>> {
                    let mut line = String::new();
                    let mut reader = stdin.lock();
                    Ok(if reader.read_line(&mut line)? == 0 {
                        None
                    } else {
                        Some(line)
                    })
                };
                let mut stdout = io::stdout();
                if let Err(error) = run_dialogue(&mut input, &mut stdout, &setup, tracker, session)
                {
                    println!("对话已结束：{error}");
                }
            }
            InteractiveCommand::Tests(path) => {
                if !supports_external_tests {
                    println!("Cargo 项目暂不支持 stdin/stdout JSON 测试。");
                    continue;
                }
                let Some(path) = path else {
                    println!("用法: test <file.json> 或 tests <file.json>");
                    continue;
                };
                let path = match absolute_path(Path::new(&path)) {
                    Ok(path) => path,
                    Err(error) => {
                        println!("测试文件路径无效: {error}");
                        continue;
                    }
                };
                match load_tests(&path) {
                    Ok(cases) => {
                        println!("已加载 {} 个测试用例: {}", cases.len(), path.display());
                        return Ok(LoopAction::UseTests { path, cases });
                    }
                    Err(error) => println!("加载测试文件失败: {error}"),
                }
            }
            InteractiveCommand::Case => {
                if !supports_external_tests {
                    println!("Cargo 项目模式暂不支持生成并执行 stdin/stdout JSON 测试用例。");
                    continue;
                }
                if let Err(error) = generate_case_file(
                    problem_path,
                    assignment,
                    knowledge,
                    tracker,
                    session,
                    model_config,
                    current_policy,
                    interactive_input,
                ) {
                    println!("生成测试用例失败: {error}");
                }
                store.save_auto_session(session)?;
            }
            InteractiveCommand::Config => {
                let target = config_path
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| store.config_path());
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                let stdout = io::stdout();
                let mut writer = stdout.lock();
                match pada::config::wizard::run_config_wizard_for_profile(
                    &mut reader,
                    &mut writer,
                    &target,
                    active_profile_name,
                ) {
                    Ok(Some(outcome)) => return Ok(LoopAction::ConfigurationChanged(outcome)),
                    Ok(None) => {}
                    Err(error) => println!("配置未保存: {error}"),
                }
            }
            InteractiveCommand::Help => println!("{}", help_text()),
            InteractiveCommand::Exit => return Ok(LoopAction::Exit),
            InteractiveCommand::Prompt(value) if value.is_empty() => {}
            InteractiveCommand::Prompt(value) => {
                if let Some(suggestion) = command_suggestion(&value) {
                    println!("未知命令「{value}」。你是不是想输入 {suggestion}？")
                } else {
                    println!("未知命令「{value}」。输入 / 查看可用命令。")
                }
            }
        }
        tracker.persist(usage_history_path)?;
        store.save_auto_session(session)?;
    }
}

fn read_tutor_line(prompt: &str) -> io::Result<Option<String>> {
    #[cfg(unix)]
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        return read_tutor_line_raw(prompt);
    }

    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    Ok((io::stdin().read_line(&mut line)? != 0).then_some(line))
}

#[cfg(unix)]
fn read_tutor_line_raw(prompt: &str) -> io::Result<Option<String>> {
    let _raw_mode = RawTerminalMode::enable()?;
    let mut stdout = io::stdout().lock();
    let mut stdin = io::stdin().lock();
    let mut input = String::new();
    let mut escape_bytes = 0_u8;
    write!(stdout, "{prompt}")?;
    stdout.flush()?;

    loop {
        let mut byte = [0_u8; 1];
        if stdin.read(&mut byte)? == 0 {
            if input.starts_with('/') {
                finish_command_menu(&mut stdout, prompt, &input)?;
            } else {
                writeln!(stdout)?;
            }
            return Ok(None);
        }
        if escape_bytes > 0 {
            escape_bytes -= 1;
            continue;
        }
        match byte[0] {
            b'\r' | b'\n' => {
                if input.starts_with('/') {
                    finish_command_menu(&mut stdout, prompt, &input)?;
                } else {
                    writeln!(stdout)?;
                }
                return Ok(Some(input));
            }
            4 if input.is_empty() => {
                writeln!(stdout)?;
                return Ok(None);
            }
            8 | 127 => {
                let was_command = input.starts_with('/');
                let removed_width = input
                    .pop()
                    .map(|character| UnicodeWidthStr::width(character.encode_utf8(&mut [0; 4])))
                    .unwrap_or(0);
                if was_command || input.starts_with('/') {
                    render_command_menu(&mut stdout, prompt, &input)?;
                } else {
                    for _ in 0..removed_width {
                        write!(stdout, "\x08 \x08")?;
                    }
                    stdout.flush()?;
                }
            }
            9 if input.starts_with('/') => {
                let matches = matching_commands(&input);
                if let [command] = matches.as_slice() {
                    input.clear();
                    input.push_str(command.name);
                    if matches!(
                        command.name,
                        "/hint" | "/ask" | "/test" | "/effort" | "/save"
                    ) {
                        input.push(' ');
                    }
                    render_command_menu(&mut stdout, prompt, &input)?;
                }
            }
            21 => {
                input.clear();
                render_command_menu(&mut stdout, prompt, &input)?;
            }
            27 => escape_bytes = 2,
            value if value >= 32 => {
                let mut bytes = vec![value];
                let expected = utf8_character_len(value);
                if expected > 1 {
                    let mut remaining = vec![0_u8; expected - 1];
                    stdin.read_exact(&mut remaining)?;
                    bytes.extend(remaining);
                }
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                input.push_str(text);
                if input.starts_with('/') {
                    render_command_menu(&mut stdout, prompt, &input)?;
                } else {
                    write!(stdout, "{text}")?;
                    stdout.flush()?;
                }
            }
            _ => {}
        }
    }
}

#[cfg(unix)]
fn utf8_character_len(first: u8) -> usize {
    match first {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    }
}

#[cfg(unix)]
fn render_command_menu(writer: &mut impl Write, prompt: &str, input: &str) -> io::Result<()> {
    let matches = matching_commands(input);
    write!(writer, "\r\x1b[J{prompt}{input}")?;
    for command in &matches {
        write!(writer, "\r\n  {:<16} {}", command.name, command.description)?;
    }
    if !matches.is_empty() {
        write!(
            writer,
            "\x1b[{}A\r\x1b[{}C",
            matches.len(),
            UnicodeWidthStr::width(prompt) + UnicodeWidthStr::width(input)
        )?;
    }
    writer.flush()
}

#[cfg(unix)]
fn finish_command_menu(writer: &mut impl Write, prompt: &str, input: &str) -> io::Result<()> {
    write!(writer, "\r\x1b[J{prompt}{input}\r\n")?;
    writer.flush()
}

#[allow(clippy::too_many_arguments)]
fn generate_case_file(
    problem_path: &Path,
    assignment: &Assignment,
    knowledge: &pada::memory::KnowledgeProfile,
    tracker: &mut UsageTracker,
    session: &mut Session,
    model_config: Option<&pada::config::model::ModelConfig>,
    policy: EffortPolicy,
    interactive_input: bool,
) -> pada::error::Result<()> {
    let llm_step_start = session.step_count();
    let config = model_config.ok_or_else(|| {
        pada::error::PadaError::Config("尚未配置模型；请先在导师模式输入 config 完成配置".into())
    })?;
    if !tracker.check_budget() {
        return Err(pada::error::PadaError::Llm(
            "Token 预算已用尽，未生成测试用例".into(),
        ));
    }

    let profile_summary = knowledge.prompt_summary_at(pada::memory::now_timestamp());
    let messages = pada::tools::test_gen::build_prompt_with_profile(assignment, &profile_summary);
    let client = Arc::new(LlmClient::with_effort(config.clone(), policy));
    eprintln!("⏳ 正在调用模型生成测试用例…（输入 q 或 cancel 并回车可停止）");
    io::stderr().flush()?;

    let response = match run_recorded_model_task(
        client,
        &messages,
        interactive_input,
        ModelTaskKind::TestGeneration,
        session,
        |_| {},
    ) {
        ModelTaskOutcome::Completed(Ok(response)) => response,
        ModelTaskOutcome::Completed(Err(error)) => {
            session.add_step(
                StepBuilder::new(session.step_count())
                    .tool_call(ToolCall::new(
                        "test_case_generation",
                        "stream=true",
                        error.to_string(),
                    ))
                    .decision(AgentDecision::new(
                        "test_case_generation_failed",
                        "模型请求或响应读取失败，尚未进入 JSON 用例校验",
                    ))
                    .build(),
            );
            return Err(error);
        }
        ModelTaskOutcome::Cancelled => {
            eprintln!("■ 已取消测试用例生成。");
            return Ok(());
        }
    };
    eprintln!("✓ 模型生成完成，正在校验 JSON…");

    let usage = pada::telemetry::UsageRecord::from_response(&response, config);
    tracker.record(&response, config);
    session.record_usage(usage.clone());
    session.add_step(
        StepBuilder::new(session.step_count())
            .llm_exchange(LlmExchange {
                messages,
                response: response.clone(),
                usage: Some(usage),
            })
            .decision(AgentDecision::new(
                "test_case_generation",
                "根据当前题目与学习画像生成测试用例，并由 Rust 校验 JSON 结构",
            ))
            .build(),
    );

    print_model_statistics(&session.steps[llm_step_start..]);
    response.ensure_complete()?;
    let cases = pada::tools::test_gen::parse_test_cases(&response.content)?;
    let path = pada::tools::test_gen::save_generated_test_cases(problem_path, &cases)?;
    println!(
        "已生成 {} 个测试用例并保存到: {}\n输入 test {} 可立即用于当前代码。",
        cases.len(),
        path.display(),
        path.display()
    );
    Ok(())
}

fn step_gate(
    controller: &mut StepController,
    stage: &str,
    detail: impl AsRef<str>,
    session: &mut Session,
) -> pada::error::Result<bool> {
    let (current, total) = controller.next_position();
    if !controller.should_prompt() {
        return Ok(true);
    }
    loop {
        println!("\n[逐步模式 {current}/{total}] {stage}");
        println!("  {}", detail.as_ref());
        print!("  Enter/c 执行 · a 执行本轮剩余步骤 · h 说明 · q 取消 > ");
        io::stdout().flush()?;
        let mut input = String::new();
        if io::stdin().read_line(&mut input)? == 0 {
            println!("\n输入结束，诊断已取消。");
            return Ok(false);
        }
        let choice = parse_step_choice(&input);
        session.add_step(
            StepBuilder::new(session.step_count())
                .user_input(if input.trim().is_empty() {
                    "<Enter>"
                } else {
                    input.trim()
                })
                .decision(AgentDecision::new(
                    "step_control",
                    format!("阶段 {stage} 的逐步选择：{choice:?}"),
                ))
                .build(),
        );
        match choice {
            StepChoice::Continue => return Ok(true),
            StepChoice::RunRemaining => {
                controller.run_remaining();
                println!("将连续执行本轮剩余步骤。");
                return Ok(true);
            }
            StepChoice::Cancel => {
                println!("诊断已取消。");
                return Ok(false);
            }
            StepChoice::Help => {
                println!("  Enter/c 执行当前阶段，a 执行剩余阶段，q 取消。")
            }
            StepChoice::Invalid => println!("  无法识别该输入，请使用 Enter、c、a、h 或 q。"),
        }
    }
}

fn load_tests(path: &Path) -> pada::error::Result<Vec<TestCase>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| pada::error::PadaError::FileNotFound(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| pada::error::PadaError::Parse(format!("测试文件格式错误: {e}")))
}

fn load_profile(
    config_path: Option<&Path>,
    requested: Option<&str>,
) -> pada::error::Result<Option<(String, pada::config::model::ModelConfig)>> {
    let Some(path) = config_path else {
        if requested.is_some() {
            return Err(pada::error::PadaError::Config(
                "找不到模型配置；请先进入导师模式运行 config".into(),
            ));
        }
        return Ok(None);
    };
    let config = pada::config::model::Config::load(path)?;
    if requested.is_none() && config.profiles.is_empty() {
        return Ok(None);
    }
    let name = requested.unwrap_or(&config.active_profile);
    let model = config
        .profiles
        .get(name)
        .ok_or_else(|| pada::error::PadaError::Config(format!("profile 不存在: {name}")))?;
    Ok(Some((name.to_owned(), model.clone())))
}

fn output_report(
    report: &DiagnosticReport,
    path: Option<&Path>,
    store: &DataStore,
    streamed: &StreamedReportEntries,
) -> pada::error::Result<()> {
    print_report_excluding(report, streamed)?;
    if let Some(name) = path {
        let saved = store.save_report(name, &report.to_markdown())?;
        eprintln!("诊断报告已导出: {}", saved.display());
    }
    Ok(())
}

fn maybe_export(session: &Session, path: Option<&Path>, store: &DataStore, announce: bool) {
    if let Some(name) = path {
        match store.export_session(name, session) {
            Ok(path) if announce => eprintln!("会话已导出: {}", path.display()),
            Ok(_) => {}
            Err(e) => eprintln!("保存会话失败: {e}"),
        }
    }
}

fn print_report_excluding(
    report: &DiagnosticReport,
    streamed: &StreamedReportEntries,
) -> pada::error::Result<()> {
    if streamed.paginated && io::stdin().is_terminal() && io::stdout().is_terminal() {
        return print_report_pages(report);
    }
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        print!(
            "{}",
            report.to_colored_text_excluding(&streamed.compile, &streamed.tests)
        );
    } else {
        print!(
            "{}",
            report.to_text_excluding(&streamed.compile, &streamed.tests)
        );
    }
    Ok(())
}

fn print_report_pages(report: &DiagnosticReport) -> pada::error::Result<()> {
    let colored = std::env::var_os("NO_COLOR").is_none();
    let pages = report.terminal_pages(colored);
    let mut page = 0;
    #[cfg(unix)]
    let _raw_mode = RawTerminalMode::enable()?;
    render_report_page(&pages, page);
    loop {
        if pages.len() == 1 {
            break;
        }
        match pager_destination(page, pages.len(), read_pager_key()?) {
            None => break,
            Some(destination) if destination != page => {
                page = destination;
                render_report_page(&pages, page);
            }
            Some(_) => {}
        }
    }
    println!();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PagerKey {
    Next,
    Previous,
    Quit,
    Ignore,
}

fn pager_destination(page: usize, total: usize, key: PagerKey) -> Option<usize> {
    match key {
        PagerKey::Next => Some((page + 1).min(total.saturating_sub(1))),
        PagerKey::Previous => Some(page.saturating_sub(1)),
        PagerKey::Quit => None,
        PagerKey::Ignore => Some(page),
    }
}

fn render_report_page(pages: &[String], page: usize) {
    print!("\x1b[2J\x1b[H");
    println!(
        "━━ 诊断结果 · {}/{} ━━━━━━━━━━━━━━━━━━━━━━━",
        page + 1,
        pages.len()
    );
    print!("{}", pages[page]);
    println!(
        "\n────────────── {}/{} ──────────────",
        page + 1,
        pages.len()
    );
    if page + 1 == pages.len() {
        println!("[p] 上一页  [q] 结束浏览  · 已到最后一页");
    } else if page == 0 {
        println!("[Enter/n] 下一页  [q] 结束浏览");
    } else {
        println!("[Enter/n] 下一页  [p] 上一页  [q] 结束浏览");
    }
    let _ = io::stdout().flush();
}

#[cfg(unix)]
fn read_pager_key() -> io::Result<PagerKey> {
    let mut byte = [0_u8; 1];
    io::stdin().read_exact(&mut byte)?;
    Ok(match byte[0].to_ascii_lowercase() {
        b'\n' | b'\r' | b'n' => PagerKey::Next,
        b'p' => PagerKey::Previous,
        b'q' => PagerKey::Quit,
        _ => PagerKey::Ignore,
    })
}

#[cfg(not(unix))]
fn read_pager_key() -> io::Result<PagerKey> {
    let mut input = String::new();
    if io::stdin().read_line(&mut input)? == 0 {
        return Ok(PagerKey::Quit);
    }
    Ok(match input.trim().to_ascii_lowercase().as_str() {
        "" | "n" | "next" => PagerKey::Next,
        "p" | "prev" | "previous" => PagerKey::Previous,
        "q" | "quit" | "exit" => PagerKey::Quit,
        _ => PagerKey::Ignore,
    })
}

#[cfg(unix)]
struct RawTerminalMode {
    original: libc::termios,
}

#[cfg(unix)]
impl RawTerminalMode {
    fn enable() -> io::Result<Self> {
        let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: 调用处已确认标准输入是终端，指针指向一个 termios 的可写空间。
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: tcgetattr 成功后已经初始化该值。
        let original = unsafe { original.assume_init() };
        let mut raw = original;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: raw 是基于当前终端属性修改得到的有效 termios。
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { original })
    }
}

#[cfg(unix)]
impl Drop for RawTerminalMode {
    fn drop(&mut self) {
        // SAFETY: original 是从同一标准输入描述符读取的终端属性。
        let _ = unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original) };
    }
}

fn print_report_heading(level: HintLevel) {
    let colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    println!(
        "\n━━ {} · {} ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━",
        style("诊断结果", "1;36", colored),
        style(
            &format!("Hint {}", hint_level_as_number(level)),
            "1;33",
            colored
        )
    );
}

fn print_diagnostic_statistics(timings: &DiagnosticTimings, steps: &[SessionStep]) {
    let exchanges = steps
        .iter()
        .filter_map(|step| step.llm_exchange.as_ref())
        .collect::<Vec<_>>();
    let input_tokens: usize = exchanges
        .iter()
        .map(|exchange| exchange.response.input_tokens)
        .sum();
    let output_tokens: usize = exchanges
        .iter()
        .map(|exchange| exchange.response.output_tokens)
        .sum();
    let total_cost: f64 = exchanges
        .iter()
        .filter_map(|exchange| exchange.usage.as_ref())
        .map(|usage| usage.cost)
        .fold(0.0, |total, cost| total + cost);
    let colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let title = style("本轮诊断统计", "1;36", colored);
    println!("\n┌─ {title} ─────────────────────────────");
    println!(
        "│ 耗时  读取输入 {} / 编译检查 {}",
        format_ms(timings.input_ms),
        format_ms(timings.compile_ms)
    );
    println!(
        "│       分析与测试 {} / 二次验证 {} / 报告渲染 {}",
        format_ms(timings.analysis_ms),
        format_ms(timings.verification_ms),
        format_ms(timings.report_ms)
    );
    for (index, exchange) in exchanges.iter().enumerate() {
        let timings = &exchange.response.timings;
        println!(
            "│ {} #{} {} · Prompt 构建 {} / API TTFT {} / LLM 总耗时 {}",
            style("模型调用", "1;35", colored),
            index + 1,
            if exchange.response.model.is_empty() {
                "未知模型"
            } else {
                &exchange.response.model
            },
            format_ms(u128::from(timings.prompt_build_ms)),
            timings
                .api_ttft_ms
                .map(|ms| format_ms(u128::from(ms)))
                .unwrap_or_else(|| "未返回".into()),
            format_ms(u128::from(timings.total_ms))
        );
        println!(
            "│   Input Token {} / Output Token {}",
            exchange.response.input_tokens, exchange.response.output_tokens
        );
        print_response_details(&exchange.response);
    }
    print_failed_model_statistics(steps);
    println!(
        "│ {}  输入 {} / 输出 {} / 合计 {} / 成本 {:.6}",
        style("Token 合计", "1;33", colored),
        input_tokens,
        output_tokens,
        input_tokens + output_tokens,
        total_cost
    );
    println!("└──────────────────────────────────────");
}

fn print_model_statistics(steps: &[SessionStep]) {
    let exchanges = steps
        .iter()
        .filter_map(|step| step.llm_exchange.as_ref())
        .collect::<Vec<_>>();
    if exchanges.is_empty()
        && !steps.iter().any(|step| {
            step.tool_calls
                .iter()
                .any(|call| call.tool == "llm_failed_call")
        })
    {
        return;
    }
    let colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    println!(
        "\n┌─ {} ─────────────────────────────",
        style("本次模型调用统计", "1;36", colored)
    );
    let mut input = 0;
    let mut output = 0;
    let mut cost = 0.0;
    for (index, exchange) in exchanges.iter().enumerate() {
        input += exchange.response.input_tokens;
        output += exchange.response.output_tokens;
        cost += exchange
            .usage
            .as_ref()
            .map(|usage| usage.cost)
            .unwrap_or(0.0);
        let timings = &exchange.response.timings;
        println!(
            "│ {} #{}  Prompt {} / TTFT {} / 总计 {}",
            style("调用", "1;35", colored),
            index + 1,
            format_ms(u128::from(timings.prompt_build_ms)),
            timings
                .api_ttft_ms
                .map(|ms| format_ms(u128::from(ms)))
                .unwrap_or_else(|| "未返回".into()),
            format_ms(u128::from(timings.total_ms))
        );
        println!(
            "│          Input {} / Output {} Token",
            exchange.response.input_tokens, exchange.response.output_tokens
        );
        print_response_details(&exchange.response);
    }
    print_failed_model_statistics(steps);
    println!(
        "│ {}  输入 {input} / 输出 {output} / 合计 {} / 成本 {:.6}",
        style("Token 合计", "1;33", colored),
        input + output,
        cost
    );
    println!("└──────────────────────────────────────");
}

fn format_ms(ms: u128) -> String {
    if ms >= 1_000 {
        format!("{:.2} s", ms as f64 / 1_000.0)
    } else {
        format!("{ms} ms")
    }
}

fn print_response_details(response: &pada::agent::llm::LlmResponse) {
    let time = |value: Option<u64>| {
        value
            .map(|ms| format_ms(u128::from(ms)))
            .unwrap_or_else(|| "未记录".into())
    };
    println!(
        "│   首个响应事件 {} / 首个推理块 {} / 推理 Token {} / 结束原因 {}{}",
        time(response.timings.api_first_event_ms),
        time(response.timings.api_first_reasoning_ms),
        response
            .details
            .reasoning_tokens
            .map(|n| n.to_string())
            .unwrap_or_else(|| "API 未提供".into()),
        response
            .details
            .finish_reason
            .as_deref()
            .unwrap_or("未提供"),
        if response.timings.json_fallback {
            " / JSON 响应"
        } else {
            ""
        }
    );
}

fn print_failed_model_statistics(steps: &[SessionStep]) {
    for call in steps
        .iter()
        .flat_map(|step| &step.tool_calls)
        .filter(|call| call.tool == "llm_failed_call")
    {
        if let Ok(failure) =
            serde_json::from_str::<pada::agent::model_task::FailedModelCall>(&call.output)
        {
            println!(
                "│   模型{} / 耗时 {} / API 用量未知",
                if failure.cancelled {
                    "已取消"
                } else {
                    "失败"
                },
                format_ms(u128::from(failure.total_ms))
            );
        }
    }
}

fn style(text: &str, code: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn stage_line(index: usize, title: &str, detail: &str) -> String {
    let colored = io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    format!(
        "{} {}  {}",
        style(&format!("▶ [{index}/3]"), "1;36", colored),
        style(title, "1", colored),
        style(detail, "2", colored)
    )
}

#[allow(clippy::too_many_arguments)]
fn show_report_at_level(
    template: &mut DiagnosticReport,
    level: HintLevel,
    assignment: &Assignment,
    source_context: &str,
    knowledge: &mut pada::memory::KnowledgeProfile,
    tracker: &mut UsageTracker,
    session: &mut Session,
    solution_hints: &mut SolutionHintService,
    test_mapper: &TestKnowledgeMapper,
) -> pada::error::Result<()> {
    let llm_step_start = session.step_count();
    if matches!(
        level,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) && template
        .test_entries
        .iter()
        .any(|entry| entry.classified.knowledge_points.is_empty())
    {
        let failures = template
            .test_entries
            .iter()
            .map(|entry| entry.result.clone())
            .collect::<Vec<_>>();
        match test_mapper.map_failures(assignment, source_context, &failures, tracker, session) {
            Ok(mapped) => {
                let timestamp = pada::memory::now_timestamp();
                let evidence_key = stable_evidence_key(&format!(
                    "{}:{}",
                    source_context,
                    serde_json::to_string(&failures)
                        .map_err(|error| pada::error::PadaError::Parse(error.to_string()))?
                ));
                for (entry, classified) in template.test_entries.iter_mut().zip(mapped) {
                    for point in &classified.knowledge_points {
                        knowledge.record_diagnostic_once(
                            *point,
                            false,
                            format!("{evidence_key}:test:{point:?}:failed"),
                            timestamp,
                        );
                    }
                    entry.classified = classified;
                }
            }
            Err(pada::error::PadaError::Cancelled) => {
                return Err(pada::error::PadaError::Cancelled);
            }
            Err(error) => {
                eprintln!("测试知识点映射失败，将保留基础分类: {error}");
            }
        }
    }
    let mut report = template.clone();
    for entry in &mut report.compile_entries {
        entry.hint = generate_compile_hint(&entry.diag, &entry.classified, level);
    }
    for entry in &mut report.test_entries {
        entry.hint = generate_test_result_hint(&entry.result, &entry.classified, level);
    }
    print_report_heading(level);
    let streamed = solution_hints.enrich(
        &mut report,
        assignment,
        source_context,
        knowledge,
        tracker,
        session,
        true,
    );
    print_report_excluding(&report, &streamed)?;
    println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
    print_model_statistics(&session.steps[llm_step_start..]);
    Ok(())
}

fn run_history(store: &DataStore, requested: Option<&str>, full: bool) -> pada::error::Result<()> {
    let Some(requested) = requested else {
        let sessions = store.recent_sessions()?;
        if sessions.is_empty() {
            println!("还没有自动保存的会话。");
            return Ok(());
        }
        println!("最近的诊断会话：");
        for (index, stored) in sessions.iter().enumerate() {
            println!(
                "  {}. {} · {} · {} 步",
                index + 1,
                stored.session.display_title(),
                stored.session.id,
                stored.session.step_count()
            );
        }
        println!("使用 `pada history <序号或ID> [--full]` 查看轨迹。");
        return Ok(());
    };
    let session = load_session_reference(store, requested)?;
    print!("{}", session.format_trace(full));
    Ok(())
}

fn run_replay(store: &DataStore, requested: &str) -> pada::error::Result<()> {
    let session = load_session_reference(store, requested)?;
    let reports = session.replay_reports();
    if reports.is_empty() {
        return Err(pada::error::PadaError::Parse(
            "该会话没有保存可回放的诊断报告；可使用 history --full 查看已有轨迹".into(),
        ));
    }
    for (index, report) in reports.iter().enumerate() {
        if reports.len() > 1 {
            println!("\n===== 已保存报告 {}/{} =====", index + 1, reports.len());
        }
        print!("{report}");
        if !report.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

fn load_session_reference(store: &DataStore, requested: &str) -> pada::error::Result<Session> {
    let direct = Path::new(requested);
    if direct.is_file() {
        return Session::load(direct);
    }
    let exported = store.exported_session_path(direct);
    if exported.is_file() {
        return Session::load(&exported);
    }
    let sessions = store.recent_sessions()?;
    select_session(&sessions, requested)
        .map(|stored| stored.session.clone())
        .ok_or_else(|| {
            pada::error::PadaError::Parse(format!(
                "找不到会话「{requested}」；可先运行 pada history 查看列表"
            ))
        })
}

fn run_resume(
    store: &DataStore,
    requested: Option<&str>,
    last: bool,
    no_interactive: bool,
    effort_override: Option<EffortMode>,
    force_interactive: bool,
) -> pada::error::Result<()> {
    let sessions = store.recent_sessions()?;
    if sessions.is_empty() {
        println!(
            "还没有可恢复的自动会话。运行一次 diagnose 后，会话将保存在 {}。",
            store.auto_sessions_dir().display()
        );
        return Ok(());
    }
    let interactive = (io::stdin().is_terminal() || force_interactive) && !no_interactive;
    let colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    if !last {
        println!(
            "╭─ {} ─────────────────────────────────────────",
            style("最近的诊断会话", "1;36", colored)
        );
        for (index, stored) in sessions.iter().enumerate() {
            if index > 0 {
                println!("│");
            }
            println!(
                "│  {}  {}",
                style(&format!("{:02}", index + 1), "1;33", colored),
                style(&stored.session.display_title(), "1", colored)
            );
            println!(
                "│      {:<8} {}",
                "题目",
                stored.session.problem_path_text()
            );
            println!(
                "│      {:<8} {}",
                "提交",
                stored.session.submission_path_text()
            );
            println!(
                "│      {:<8} {}",
                "描述",
                style(&stored.session.description_preview(100), "2", colored)
            );
            println!(
                "│      {:<8} {}",
                "更新",
                pada::memory::elapsed_text(
                    stored.session.updated_at,
                    pada::memory::now_timestamp()
                )
            );
            println!(
                "│      {:<8} {}",
                "会话 ID",
                style(&stored.session.id, "2", colored)
            );
        }
        println!("╰──────────────────────────────────────────────────");
    }

    let choice = match (requested, last) {
        (_, true) => "1".to_owned(),
        (Some(value), false) => value.to_owned(),
        (None, false) if interactive => {
            print!("\n{} ", style("请选择会话序号：", "1;36", colored));
            io::stdout().flush()?;
            let mut value = String::new();
            io::stdin().read_line(&mut value)?;
            value.trim().to_owned()
        }
        (None, false) => {
            println!("请再次运行 `pada resume <序号>` 继续指定会话。");
            return Ok(());
        }
    };
    let selected = select_session(&sessions, &choice)
        .ok_or_else(|| pada::error::PadaError::Parse(format!("找不到会话选择「{choice}」")))?;
    let context = selected.session.context.clone().ok_or_else(|| {
        pada::error::PadaError::Parse(
            "该记录来自旧版本，缺少恢复所需的文件路径；仍可通过 --history 手动回放".into(),
        )
    })?;
    let effort = effort_override.unwrap_or(context.effort);
    eprintln!(
        "正在恢复：{}（题目：{}，从 Hint 1 开始，思考模式：{}）",
        selected.session.display_title(),
        selected.session.problem_path_text(),
        effort
    );
    run_diagnose(
        DiagnoseOptions {
            problem: context.problem,
            code: context.code,
            project: context.project,
            language: context.language.clone().unwrap_or_else(|| "auto".into()),
            entry: context.entry.clone(),
            target: context.target.clone(),
            bin: context.bin.clone(),
            cc: context.cc.clone(),
            cxx: context.cxx.clone(),
            python: context.python.clone(),
            c_std: context.c_std.clone(),
            cpp_std: context.cpp_std.clone(),
            native_tests: context.native_tests.unwrap_or(false),
            compile_timeout: context
                .compile_timeout_secs
                .unwrap_or(DEFAULT_COMPILE_TIMEOUT_SECS),
            run_timeout: context.run_timeout_secs.unwrap_or(DEFAULT_RUN_TIMEOUT_SECS),
            sandbox: context.sandbox,
            compile_memory_mib: context
                .compile_memory_mib
                .unwrap_or(DEFAULT_COMPILE_MEMORY_MIB),
            run_memory_mib: context.run_memory_mib.unwrap_or(DEFAULT_RUN_MEMORY_MIB),
            process_limit: context.process_limit.unwrap_or(DEFAULT_PROCESS_LIMIT),
            max_output_kib: context.max_output_kib.unwrap_or(DEFAULT_MAX_OUTPUT_KIB),
            tests: context.tests,
            generate_tests: false,
            hint: 1,
            profile: context.profile,
            budget: context.budget,
            period_budget: context.period_budget,
            effort,
            report: None,
            history: Some(selected.path.clone()),
            save: None,
            config: context.config,
            memory: context.memory,
            step: false,
            interactive,
        },
        store,
    )
}

fn select_session<'a>(sessions: &'a [StoredSession], choice: &str) -> Option<&'a StoredSession> {
    choice
        .parse::<usize>()
        .ok()
        .and_then(|index| index.checked_sub(1))
        .and_then(|index| sessions.get(index))
        .or_else(|| sessions.iter().find(|item| item.session.id == choice))
}

fn absolute_path(path: &Path) -> pada::error::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn stable_evidence_key(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn run_kb(command: KbCommand, store: &DataStore) -> pada::error::Result<()> {
    let kb = pada::kb::KbStore::new(store.root().join("kb"));
    match command {
        KbCommand::Status => {
            let status = kb.status()?;
            if !status.synced {
                println!(
                    "知识库尚未同步。运行 `pada kb sync rust-official` 下载 Rust 官方资料；\
                     未同步时 Rust 基础诊断照常工作。"
                );
                return Ok(());
            }
            println!("知识库目录 {}", status.root.display());
            for source in &status.sources {
                println!(
                    "✓ {:<12} {} · {} 个章节 · 版本 {} · {} · 同步于 {}",
                    source.id,
                    source.url,
                    source.chunks,
                    source.version,
                    source.license,
                    source.synced_at
                );
            }
            println!("共 {} 个文档块", status.total_chunks);
            Ok(())
        }
        KbCommand::Sync { source } => {
            let source = source.as_deref().unwrap_or(pada::kb::SOURCE_RUST_OFFICIAL);
            let interactive = io::stdin().is_terminal();
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let progress_cancel = std::sync::Arc::clone(&cancel);
            let progress = std::thread::spawn(move || {
                if !interactive {
                    return;
                }
                // 协作式取消：终端中输入 q / cancel / exit 停止同步。
                let mut line = String::new();
                loop {
                    line.clear();
                    if io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let command = line.trim().to_ascii_lowercase();
                    if matches!(command.as_str(), "q" | "cancel" | "exit") {
                        progress_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        eprintln!("已请求取消同步…");
                        return;
                    }
                }
            });
            let mut count = 0usize;
            let report = match kb.sync(
                source,
                &mut |message: &str| {
                    count += 1;
                    if count.is_multiple_of(10) || count == 1 {
                        eprintln!("{message}");
                    }
                },
                &cancel,
            ) {
                Ok(report) => report,
                Err(error) => {
                    if matches!(error, pada::error::PadaError::Cancelled) {
                        eprintln!("同步已取消；已有索引未受影响。");
                    }
                    return Err(error);
                }
            };
            println!(
                "同步完成：{} 个来源，{} 个文档块，下载 {} 字节。",
                report.sources.len(),
                report.total_chunks,
                report.downloaded_bytes
            );
            for source in &report.sources {
                println!(
                    "  {} · {} · 许可 {} · 版本 {}",
                    source.name, source.url, source.license, source.version
                );
            }
            let _ = progress.join();
            Ok(())
        }
        KbCommand::Search { query } => {
            let error_code = query
                .strip_prefix('E')
                .filter(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
                .map(|_| query.to_ascii_uppercase());
            let text = if error_code.is_some() {
                None
            } else {
                Some(query.clone())
            };
            let hits = kb.search(&pada::kb::KbQuery {
                language: pada::language::Language::Rust,
                error_code,
                knowledge_points: Vec::new(),
                text,
            })?;
            if hits.is_empty() {
                println!(
                    "没有匹配结果。若尚未同步，可运行 `pada kb sync rust-official` 建立索引。"
                );
                return Ok(());
            }
            for hit in &hits {
                println!(
                    "[{:.1}] {} — {}",
                    hit.score,
                    hit.section,
                    hit.url.as_str().split('#').next().unwrap_or(&hit.url)
                );
                if let Some(anchor) = &hit.anchor {
                    println!("      anchor: {anchor}");
                }
                println!(
                    "      来源：{}（{}，版本 {}）",
                    hit.source_name, hit.license, hit.version
                );
                println!("      {}", hit.reason);
                let summary: String = hit.summary.chars().take(160).collect();
                println!("      {summary}…");
                println!();
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pada::agent::llm::{ChatMessage, ChatModel, LlmResponse};
    use pada::config::model::{Config, ModelConfig};
    use pada::models::RustKnowledgePoint;

    struct MappingModel;

    #[test]
    fn pager_stays_on_boundaries_until_user_quits() {
        assert_eq!(pager_destination(0, 6, PagerKey::Previous), Some(0));
        assert_eq!(pager_destination(0, 6, PagerKey::Next), Some(1));
        assert_eq!(pager_destination(5, 6, PagerKey::Next), Some(5));
        assert_eq!(pager_destination(5, 6, PagerKey::Quit), None);
    }

    #[test]
    fn empty_profile_file_loads_as_unconfigured_after_last_profile_is_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        Config::new().save(&path).unwrap();

        assert!(load_profile(Some(&path), None).unwrap().is_none());
        assert!(load_profile(Some(&path), Some("missing")).is_err());
    }

    impl ChatModel for MappingModel {
        fn chat(&self, _messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
            Ok(LlmResponse {
                content: r#"{"mappings":[{"index":0,"knowledge_points":["Iterator"]}]}"#.into(),
                input_tokens: 20,
                output_tokens: 8,
                model: "mapping-model".into(),
                details: Default::default(),
                timings: Default::default(),
            })
        }
    }

    #[test]
    fn upgrading_to_concept_maps_pending_test_knowledge() {
        let result = pada::models::TestResult {
            name: "reverse".into(),
            passed: false,
            actual_output: "1 2 3".into(),
            expected_output: "3 2 1".into(),
            runtime_error: None,
        };
        let mut report = DiagnosticReport::new();
        report.add_test(TestReportEntry {
            classified: classify_test_result(&result),
            hint: generate_test_result_hint(
                &result,
                &classify_test_result(&result),
                HintLevel::Category,
            ),
            result,
        });
        let assignment = Assignment {
            title: "逆序".into(),
            description: "逆序输出整数".into(),
        };
        let mapper = TestKnowledgeMapper::with_model(
            ModelConfig::local("mapping-model", 8_192),
            Box::new(MappingModel),
        );
        let mut hints = SolutionHintService::new(None);
        let mut knowledge = pada::memory::KnowledgeProfile::default();
        let mut tracker = UsageTracker::new();
        let mut session = Session::new("test");

        show_report_at_level(
            &mut report,
            HintLevel::Concept,
            &assignment,
            "fn main() {}",
            &mut knowledge,
            &mut tracker,
            &mut session,
            &mut hints,
            &mapper,
        )
        .unwrap();

        assert_eq!(
            report.test_entries[0].classified.knowledge_points,
            vec![pada::models::KnowledgePoint::Rust(
                RustKnowledgePoint::Iterator
            )]
        );
        assert_eq!(tracker.session().total_tokens(), 28);
        assert_eq!(session.usage_records.len(), 1);
    }
}
