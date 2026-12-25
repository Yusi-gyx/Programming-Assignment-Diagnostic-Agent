//! 精简 CLI 入口：仅负责参数解析、终端输入/输出绑定、向导交互并调用 `crate::app` 核心。

pub mod renderer;
pub mod terminal;

use crate::agent::progress::CancelToken;
use crate::analysis::hint::hint_level_as_number;
use crate::app::doctor::run_doctor_checks;
use crate::app::session_runner::{
    DEFAULT_COMPILE_MEMORY_MIB, DEFAULT_COMPILE_TIMEOUT_SECS, DEFAULT_MAX_OUTPUT_KIB,
    DEFAULT_PROCESS_LIMIT, DEFAULT_RUN_MEMORY_MIB, DEFAULT_RUN_TIMEOUT_SECS, SessionFlow,
    SessionOptions, TutorSession,
};
use crate::config::effort::EffortMode;
use crate::config::model::Config;
use crate::config::wizard::{WizardOutcome, run_config_wizard_for_profile};
use crate::error::{PadaError, Result};
use crate::history::Session;
use crate::kb::{KbStore, SOURCE_RUST_OFFICIAL, parse_search_query, source_id_for_language};
use crate::language::Language;
use crate::storage::{DataStore, StoredSession};
use crate::tools::process::SandboxMode;
use clap::{ArgGroup, Args, CommandFactory, Parser, Subcommand};
use renderer::{CliEventSink, style};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use terminal::{NonBlockingCancelWatcher, TerminalLine, prompt_startup_selection, read_tutor_line};

#[derive(Parser)]
#[command(
    name = "pada",
    about = "面向编程学习的多语言编程作业诊断与学习助手（Rust / C / C++ / Python）"
)]
struct Cli {
    /// 指定 PADA 数据目录；默认使用 PADA_HOME 或 ~/.pada
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// 执行命令前切换工作目录
    #[arg(short = 'C', long = "cd", global = true)]
    working_directory: Option<PathBuf>,
    /// 内部参数：允许宿主在管道 stdin 下保持交互模式
    #[arg(long, global = true, hide = true)]
    force_interactive: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// 诊断一次作业提交；在终端中默认进入导师会话
    Diagnose(DiagnoseArgs),
    /// 一次性非交互诊断，适合脚本和 CI（等同 diagnose --print）
    Exec(DiagnoseArgs),
    /// 恢复最近的自动会话；支持交互选择或直接指定序号/ID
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
        /// 在低提示等级也显示完整编译/测试证据（关闭默认逐级隐藏）
        #[arg(long)]
        show_evidence: bool,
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
    /// 检查各语言工具链、沙箱、配置与知识库状态
    Doctor,
    /// 管理本地官方知识库（status / sync / search）
    Kb {
        #[command(subcommand)]
        command: KbCommand,
    },
    /// 离线概念学习、错误码百科与交互式沙箱预测实验
    Learn {
        /// 主题 ID、知识点关键词、错误码（如 E0382）或输入 `lab` 进入实验模式
        topic: Option<String>,
        /// 当第一个参数为 `lab` 时指定实验主题
        lab_topic: Option<String>,
        /// 按语言筛选（rust / c / cpp / python）
        #[arg(long)]
        language: Option<String>,
        /// 实验沙箱模式：auto / required / off
        #[arg(long, default_value_t = SandboxMode::Auto)]
        sandbox: SandboxMode,
    },
    /// 按语言查看基于前置依赖与掌握度的分阶段新手学习路径
    Path {
        /// 指定语言（rust / c / cpp / python）；省略则默认展示 Rust 路径
        #[arg(long)]
        language: Option<String>,
    },
    /// 自动错题本：查看历史错题、前后修复 Diff、反思笔记与 Markdown 导出
    Notebook {
        #[command(subcommand)]
        command: Option<NotebookCommand>,
    },
    /// 针对薄弱点的间隔复习与离线微练习（沙箱判题）
    Practice {
        #[command(subcommand)]
        command: Option<PracticeCommand>,
    },
    /// 启动本地 Web 界面（SSE 事件流 + 多语言学习工作台）
    Web {
        /// Web 服务监听地址；默认仅本机可访问
        #[arg(long, default_value = "127.0.0.1:7878")]
        bind: std::net::SocketAddr,
        /// 明确允许监听非回环地址（Web 界面不提供身份认证）
        #[arg(long)]
        allow_remote: bool,
    },
}

#[derive(Subcommand)]
enum KbCommand {
    /// 查看四语言官方知识库同步状态、版本与块数
    Status,
    /// 显式同步指定来源（默认 rust-official）；普通诊断不会联网
    Sync {
        /// 来源 ID：rust-official / python-official / c-official / cpp-official / all
        source: Option<String>,
    },
    /// 本地离线检索指定语言的知识库
    Search {
        /// 检索文本、Rust 错误码（E0382）或 Python 异常名（IndexError）
        query: String,
        /// 目标语言：rust（默认）、c、cpp、python
        #[arg(long, default_value = "rust")]
        language: String,
    },
}

#[derive(Subcommand)]
enum NotebookCommand {
    /// 列出已收录的错题
    List {
        #[arg(long)]
        language: Option<String>,
        /// 筛选状态：open / resolved
        #[arg(long)]
        status: Option<String>,
    },
    /// 查看单条错题详情与修复前后 Diff
    Show { id: String },
    /// 为某条错题记录个人反思笔记
    Note { id: String, text: String },
    /// 统计错题分布与高频薄弱知识点
    Stats,
    /// 导出错题本为 Markdown 文件
    Export {
        file: PathBuf,
        #[arg(long)]
        language: Option<String>,
    },
    /// 从历史自动会话回填错题记录
    Backfill,
}

#[derive(Subcommand)]
enum PracticeCommand {
    /// 查看间隔复习到期队列
    Queue {
        #[arg(long)]
        language: Option<String>,
    },
    /// 列出全部离线微练习
    List {
        #[arg(long)]
        language: Option<String>,
    },
    /// 在隔离工作区开启一道推荐或指定主题的微练习
    Start {
        /// 练习 ID 或知识点关键词（省略则按复习队列自动推荐）
        topic: Option<String>,
        #[arg(long)]
        language: Option<String>,
    },
    /// 在真实沙箱中判题并结算掌握度
    Check {
        /// 练习 ID
        id: String,
        /// 可选自定义代码文件路径（默认检查隔离工作区中的源文件）
        #[arg(long)]
        file: Option<PathBuf>,
        /// 本题使用的最高提示等级（1-5，影响掌握度结算权重）
        #[arg(long, default_value_t = 1)]
        hint_level: u8,
        #[arg(long, default_value_t = SandboxMode::Auto)]
        sandbox: SandboxMode,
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
    /// C / C++ 运行期 Sanitizer：auto（默认轻量 UBSan）/ ubsan / address / off
    #[arg(long)]
    sanitize: Option<crate::tools::native::SanitizerMode>,
    /// 要求运行项目原生测试（Python 为 pytest；Cargo 与 CMake 默认在项目中运行）
    #[arg(long)]
    native_tests: bool,
    /// 每个编译子进程的超时秒数
    #[arg(long, default_value_t = DEFAULT_COMPILE_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..))]
    compile_timeout: u64,
    /// 每个外部 stdin/stdout 测试用例的超时秒数
    #[arg(long, default_value_t = DEFAULT_RUN_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..))]
    run_timeout: u64,
    /// 学生代码沙箱：auto/required/off；auto 在不支持时警告并回退
    #[arg(long, default_value_t = SandboxMode::Auto)]
    sandbox: SandboxMode,
    /// 编译子进程内存上限（MiB）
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
    /// 在低提示等级也显示完整编译/测试证据（关闭默认逐级隐藏）
    #[arg(long)]
    show_evidence: bool,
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
    /// 学习画像文件；不存在时自动创建
    #[arg(long)]
    memory: Option<PathBuf>,
    /// 引导式逐步执行（保留向后兼容参数）
    #[arg(long)]
    step: bool,
    /// 即使在终端中也打印一次诊断后退出
    #[arg(short = 'p', long = "print", alias = "no-interactive")]
    no_interactive: bool,
}

/// CLI 主入口。
pub fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    if let Some(directory) = cli.working_directory {
        std::env::set_current_dir(&directory).map_err(|error| {
            PadaError::FileNotFound(format!("{}: {error}", directory.display()))
        })?;
    }
    let force_interactive = cli.force_interactive;
    let store = DataStore::discover(cli.data_dir)?;

    match cli.command {
        Some(Commands::Diagnose(args)) => run_diagnose_args(args, false, force_interactive, store),
        Some(Commands::Exec(args)) => run_diagnose_args(args, true, false, store),
        Some(Commands::Resume {
            session,
            last,
            no_interactive,
            effort,
            show_evidence,
        }) => run_resume(
            store,
            session.as_deref(),
            last,
            no_interactive,
            effort,
            force_interactive,
            show_evidence,
        ),
        Some(Commands::History { session, full }) => run_history(&store, session.as_deref(), full),
        Some(Commands::Replay { session }) => run_replay(&store, &session),
        Some(Commands::Config) => run_config(&store),
        Some(Commands::Doctor) => run_doctor(&store),
        Some(Commands::Kb { command }) => run_kb(command, &store),
        Some(Commands::Learn {
            topic,
            lab_topic,
            language,
            sandbox,
        }) => run_learn(
            topic.as_deref(),
            lab_topic.as_deref(),
            language.as_deref(),
            sandbox,
            &store,
        ),
        Some(Commands::Path { language }) => run_path(language.as_deref(), &store),
        Some(Commands::Notebook { command }) => run_notebook(command, &store),
        Some(Commands::Practice { command }) => run_practice(command, &store),
        Some(Commands::Web { bind, allow_remote }) => crate::web::serve(crate::web::WebOptions {
            bind,
            allow_remote,
            executable: std::env::current_exe()?,
            data_dir: store.root().to_path_buf(),
            working_directory: std::env::current_dir()?,
        }),
        None if io::stdin().is_terminal() || force_interactive => run_startup(store),
        None => {
            Cli::command().print_help()?;
            println!();
            Ok(())
        }
    }
}

fn run_startup(store: DataStore) -> Result<()> {
    let Some(selection) = prompt_startup_selection()? else {
        return Ok(());
    };
    let options = SessionOptions {
        problem: selection.problem,
        code: selection.code,
        project: selection.project,
        language: selection.language,
        entry: selection.entry,
        target: None,
        bin: None,
        cc: None,
        cxx: None,
        python: None,
        c_std: None,
        cpp_std: None,
        sanitize: None,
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
        show_evidence: false,
        profile: None,
        budget: None,
        period_budget: None,
        effort: EffortMode::Medium,
        report: None,
        history: None,
        save: None,
        config: None,
        memory: None,
        interactive: true,
        stdin_cancel_listener: true,
    };
    run_interactive_session(options, store)
}

fn run_diagnose_args(
    args: DiagnoseArgs,
    force_print: bool,
    force_interactive: bool,
    store: DataStore,
) -> Result<()> {
    let interactive =
        (io::stdin().is_terminal() || force_interactive) && !force_print && !args.no_interactive;
    let options = SessionOptions {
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
        sanitize: args.sanitize,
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
        show_evidence: args.show_evidence,
        profile: args.profile,
        budget: args.budget,
        period_budget: args.period_budget,
        effort: args.effort,
        report: args.report,
        history: args.history,
        save: args.save,
        config: None,
        memory: args.memory,
        interactive,
        stdin_cancel_listener: interactive,
    };
    run_interactive_session(options, store)
}

fn run_interactive_session(options: SessionOptions, store: DataStore) -> Result<()> {
    let interactive = options.interactive;
    let cancel = CancelToken::new();
    let mut sink = CliEventSink::new();
    let mut tutor = TutorSession::start(options, store.clone(), cancel, &mut sink)?;
    if !interactive {
        return Ok(());
    }

    println!(
        "\n╭─ 导师会话 ──────────────────────────────────\n\
         │ Hint {}/5 · effort {} · model {}\n\
         │ 直接输入问题，或输入 / 查看会话命令\n\
         ╰──────────────────────────────────────────────",
        hint_level_as_number(tutor.hint_level()),
        tutor.effort(),
        tutor.active_profile_name().unwrap_or("未配置")
    );

    loop {
        let prompt = sink.prompt();
        let line = match read_tutor_line(&prompt) {
            Ok(TerminalLine::Line(line)) => line,
            Ok(TerminalLine::Eof | TerminalLine::Interrupted) => break,
            Err(error) => {
                eprintln!("读取终端输入失败：{error}");
                break;
            }
        };
        match tutor.handle_command(&line, &mut sink)? {
            SessionFlow::Continue => {}
            SessionFlow::NeedConfigWizard => {
                let target = tutor
                    .config_path()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| store.config_path());
                let active = tutor.active_profile_name().map(str::to_owned);
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                let stdout = io::stdout();
                let mut writer = stdout.lock();
                match run_config_wizard_for_profile(
                    &mut reader,
                    &mut writer,
                    &target,
                    active.as_deref(),
                ) {
                    Ok(Some(WizardOutcome::Activated(configured))) => {
                        drop(reader);
                        drop(writer);
                        tutor.reload_model_config(
                            Some(configured.path),
                            Some(configured.profile_name),
                            true,
                            &mut sink,
                        )?;
                    }
                    Ok(Some(WizardOutcome::Deleted { active, .. })) => {
                        drop(reader);
                        drop(writer);
                        tutor.reload_model_config(
                            Some(target),
                            active.map(|c| c.profile_name),
                            false,
                            &mut sink,
                        )?;
                    }
                    Ok(None) => {}
                    Err(error) => println!("配置未保存: {error}"),
                }
            }
            SessionFlow::Exited => break,
        }
    }
    Ok(())
}

fn run_config(store: &DataStore) -> Result<()> {
    let path = store.config_path();
    let active = if path.is_file() {
        Config::load(&path).ok().map(|config| config.active_profile)
    } else {
        None
    };
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    run_config_wizard_for_profile(&mut reader, &mut writer, &path, active.as_deref())?;
    Ok(())
}

fn run_doctor(store: &DataStore) -> Result<()> {
    let report = run_doctor_checks(store);
    print!("{}", report.to_text());
    Ok(())
}

fn run_history(store: &DataStore, requested: Option<&str>, full: bool) -> Result<()> {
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
    let session = load_session_ref(store, requested)?;
    println!("{}", session.format_trace(full));
    Ok(())
}

fn run_replay(store: &DataStore, requested: &str) -> Result<()> {
    let session = load_session_ref(store, requested)?;
    let reports = session.replay_reports();
    if reports.is_empty() {
        println!("该会话没有已保存的诊断报告。");
        return Ok(());
    }
    for (index, report) in reports.iter().enumerate() {
        if index > 0 {
            println!("\n──────────────────────────────────────────────\n");
        }
        print!("{report}");
        if !report.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

fn load_session_ref(store: &DataStore, requested: &str) -> Result<Session> {
    let as_path = Path::new(requested);
    if as_path.is_file() {
        return Session::load(as_path);
    }
    let sessions = store.recent_sessions()?;
    select_session(&sessions, requested)
        .map(|stored| stored.session.clone())
        .ok_or_else(|| PadaError::FileNotFound(format!("找不到会话：{requested}")))
}

#[allow(clippy::too_many_arguments)]
fn run_resume(
    store: DataStore,
    requested: Option<&str>,
    last: bool,
    no_interactive: bool,
    effort_override: Option<EffortMode>,
    force_interactive: bool,
    show_evidence: bool,
) -> Result<()> {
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
                "│  {:02}  {}",
                index + 1,
                style(&stored.session.display_title(), "1", colored)
            );
            println!("│      题目    {}", stored.session.problem_path_text());
            println!("│      提交    {}", stored.session.submission_path_text());
            println!("│      描述    {}", stored.session.description_preview(120));
            println!(
                "│      更新    {} · {} 步 · 会话 ID {}",
                crate::memory::elapsed_text(
                    stored.session.updated_at,
                    crate::memory::now_timestamp()
                ),
                stored.session.step_count(),
                stored.session.id
            );
        }
        println!("╰─────────────────────────────────────────────────────");
    }

    let selected = if last {
        &sessions[0]
    } else if let Some(choice) = requested {
        select_session(&sessions, choice)
            .ok_or_else(|| PadaError::FileNotFound(format!("找不到会话：{choice}")))?
    } else if interactive {
        print!(
            "请选择会话序号：1-{}（直接回车恢复第 1 个，q 退出）> ",
            sessions.len()
        );
        io::stdout().flush()?;
        let mut choice = String::new();
        if io::stdin().read_line(&mut choice)? == 0 {
            return Ok(());
        }
        let choice = choice.trim();
        if matches!(choice.to_ascii_lowercase().as_str(), "q" | "quit" | "exit") {
            return Ok(());
        }
        let chosen = if choice.is_empty() { "1" } else { choice };
        select_session(&sessions, chosen)
            .ok_or_else(|| PadaError::FileNotFound(format!("无效的会话选择：{chosen}")))?
    } else {
        &sessions[0]
    };

    let context = selected.session.context.clone().ok_or_else(|| {
        PadaError::Config(
            "该历史会话缺少启动上下文，无法恢复，只能使用 history/replay 查看。".into(),
        )
    })?;
    let effort = effort_override.unwrap_or(context.effort);
    eprintln!(
        "正在恢复：{}（题目：{}，从 hint 1 开始，思考模式：{}）",
        selected.session.display_title(),
        selected.session.problem_path_text(),
        effort
    );
    let options = SessionOptions::from_resume(
        context,
        selected.path.clone(),
        effort_override,
        show_evidence,
        interactive,
        interactive,
    );
    run_interactive_session(options, store)
}

fn select_session<'a>(sessions: &'a [StoredSession], choice: &str) -> Option<&'a StoredSession> {
    choice
        .parse::<usize>()
        .ok()
        .and_then(|index| index.checked_sub(1))
        .and_then(|index| sessions.get(index))
        .or_else(|| sessions.iter().find(|item| item.session.id == choice))
}

fn run_learn(
    topic: Option<&str>,
    lab_topic: Option<&str>,
    language_arg: Option<&str>,
    sandbox: SandboxMode,
    store: &DataStore,
) -> Result<()> {
    let lang = match language_arg {
        Some(raw) => crate::language::resolve_language_arg(raw)?,
        None => None,
    };
    let Some(first) = topic else {
        print!("{}", crate::learn::format_topic_list(lang));
        return Ok(());
    };
    if first.eq_ignore_ascii_case("lab") {
        let Some(target) = lab_topic else {
            println!("用法: pada learn lab <主题或错误码> [--language rust|c|cpp|python]");
            return Ok(());
        };
        return run_learn_lab(target, lang, sandbox, store);
    }
    let Some(lesson) = crate::learn::find_lesson(first, lang) else {
        println!("未找到与「{first}」匹配的课程。运行 `pada learn` 查看全部可用主题。");
        return Ok(());
    };
    let detail = crate::learn::LessonDetail {
        knowledge_point_name: crate::analysis::hint::knowledge_point_text(&lesson.knowledge_point),
        references: crate::learn::enrich_lesson_with_kb(lesson, &store.kb_dir()),
        lesson: lesson.clone(),
    };
    print!("{}", crate::learn::format_lesson_card(&detail));
    Ok(())
}

fn run_learn_lab(
    target: &str,
    lang: Option<Language>,
    sandbox: SandboxMode,
    store: &DataStore,
) -> Result<()> {
    let Some(lesson) = crate::learn::find_lesson(target, lang) else {
        return Err(PadaError::FileNotFound(format!(
            "未找到与「{target}」匹配的课程"
        )));
    };
    if lesson.challenges.is_empty() {
        println!("课程「{}」暂无预测实验。", lesson.title);
        return Ok(());
    }
    println!(
        "══ 沙箱预测实验：[{}] {} ══\n",
        lesson.language.label(),
        lesson.title
    );
    let profile_path = store.learning_profile_path();
    for (idx, challenge) in lesson.challenges.iter().enumerate() {
        println!(
            "--- 实验 {}/{} ---\n{}\n\n{}\n",
            idx + 1,
            lesson.challenges.len(),
            challenge.prompt,
            challenge.code
        );
        for (i, choice) in challenge.choices.iter().enumerate() {
            println!("  {}. {}", i + 1, choice);
        }
        print!("请选择你的预测 (1-{}, q 退出) › ", challenge.choices.len());
        io::stdout().flush()?;
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if matches!(trimmed.to_ascii_lowercase().as_str(), "q" | "quit" | "exit") {
            break;
        }
        let chosen = match trimmed.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) {
            Some(c) if c < challenge.choices.len() => c,
            _ => {
                println!("无效选项，跳过本题。\n");
                continue;
            }
        };
        println!(
            "正在沙箱中用真实 {} 工具链运行验证…",
            lesson.language.label()
        );
        let outcome = crate::learn::run_predict_experiment(
            lesson,
            challenge,
            chosen,
            sandbox,
            Some(&profile_path),
        )?;
        if outcome.user_passed == Some(true) {
            println!("✓ 预测正确！（已更新学习画像掌握度）");
        } else {
            println!(
                "✗ 预测不符；正确答案是 {}. {}",
                challenge.correct_choice + 1,
                challenge.choices[challenge.correct_choice]
            );
        }
        if !outcome.compiled {
            println!("真实编译器输出：\n{}", outcome.compile_output.trim());
        } else if let Some(err) = &outcome.runtime_error {
            println!("真实运行错误：\n{}", err.trim());
        } else {
            println!("真实标准输出：\n{}", outcome.stdout.trim());
        }
        if let Some(exp) = &outcome.explanation {
            println!("原理说明：{exp}\n");
        }
    }
    Ok(())
}

fn run_notebook(command: Option<NotebookCommand>, store: &DataStore) -> Result<()> {
    let path = store.notebook_path();
    let mut nb = crate::notebook::NotebookStore::load(&path)?;
    match command.unwrap_or(NotebookCommand::List {
        language: None,
        status: None,
    }) {
        NotebookCommand::List { language, status } => {
            let lang = language
                .as_deref()
                .map(crate::language::resolve_language_arg)
                .transpose()?
                .flatten();
            let st = status
                .as_deref()
                .and_then(|s| match s.to_ascii_lowercase().as_str() {
                    "open" => Some(crate::notebook::MistakeStatus::Open),
                    "resolved" => Some(crate::notebook::MistakeStatus::Resolved),
                    _ => None,
                });
            print!("{}", nb.format_list(lang, st));
        }
        NotebookCommand::Show { id } => {
            let entry = nb
                .find(&id)
                .ok_or_else(|| PadaError::FileNotFound(format!("找不到错题记录：{id}")))?;
            println!(
                "[{}] {} ({})\n状态：{:?} · 出现 {} 次 · 最高提示 Level {}\n摘要：{}\n",
                entry.language.label(),
                entry.assignment_title,
                entry.id,
                entry.status,
                entry.occurrences,
                entry.max_hint_level,
                entry.error_summary
            );
            if let Some(note) = &entry.personal_note {
                println!("个人笔记：{note}\n");
            }
            if let Some(diff) = &entry.code_diff {
                println!("修复前后 Diff：\n{diff}");
            } else {
                println!("出错时源码：\n{}", entry.before_code);
            }
        }
        NotebookCommand::Note { id, text } => {
            let updated_id = nb.set_note(Some(&id), &text)?.id.clone();
            nb.save(&path)?;
            println!("已保存错题 {updated_id} 的反思笔记。");
        }
        NotebookCommand::Stats => {
            let stats = nb.stats();
            println!(
                "错题本统计：共 {} 条（待巩固 {} / 已解决 {}）",
                stats.total, stats.open, stats.resolved
            );
            for (lang, count) in &stats.by_language {
                println!("  {lang:<8} {count} 条");
            }
            if !stats.top_knowledge_points.is_empty() {
                println!("\n高频薄弱知识点：");
                for (kp, count) in &stats.top_knowledge_points {
                    println!("  {kp} · {count} 次");
                }
            }
        }
        NotebookCommand::Export { file, language } => {
            let lang = language
                .as_deref()
                .map(crate::language::resolve_language_arg)
                .transpose()?
                .flatten();
            let md = nb.export_markdown(lang, None);
            let saved = store.save_report(&file, &md)?;
            println!("错题本 Markdown 已导出：{}", saved.display());
        }
        NotebookCommand::Backfill => {
            let imported = nb.backfill_from_sessions(store)?;
            nb.save(&path)?;
            println!(
                "已从历史自动会话回填 {imported} 条错题记录（总计 {} 条）。",
                nb.entries.len()
            );
        }
    }
    Ok(())
}

fn run_practice(command: Option<PracticeCommand>, store: &DataStore) -> Result<()> {
    match command.unwrap_or(PracticeCommand::Queue { language: None }) {
        PracticeCommand::Queue { language } => {
            let lang = language
                .as_deref()
                .map(crate::language::resolve_language_arg)
                .transpose()?
                .flatten();
            let items = crate::practice::review_queue(store, lang)?;
            print!("{}", crate::practice::format_queue_text(&items));
        }
        PracticeCommand::List { language } => {
            let lang = language
                .as_deref()
                .map(crate::language::resolve_language_arg)
                .transpose()?
                .flatten();
            let drills = crate::practice::drills_for_language(lang);
            println!("可用离线微练习（共 {} 题）：\n", drills.len());
            for d in drills {
                println!(
                    "  {:<28} [{}] [{}] {} ({})",
                    d.id,
                    d.language.label(),
                    d.difficulty,
                    d.title,
                    crate::analysis::hint::knowledge_point_text(&d.knowledge_point)
                );
            }
            println!("\n运行 `pada practice start <ID或知识点>` 创建隔离练习工作区。");
        }
        PracticeCommand::Start { topic, language } => {
            let lang = language
                .as_deref()
                .map(crate::language::resolve_language_arg)
                .transpose()?
                .flatten();
            let profile_path = store.learning_profile_path();
            let profile = if profile_path.is_file() {
                crate::memory::KnowledgeProfile::load(&profile_path)?
            } else {
                crate::memory::KnowledgeProfile::default()
            };
            let drill = crate::practice::pick_recommended_drill(
                &profile,
                lang,
                topic.as_deref(),
                crate::memory::now_timestamp(),
            )
            .ok_or_else(|| PadaError::FileNotFound("未找到匹配的离线微练习".into()))?;
            let active = crate::practice::start_practice_workspace(store, drill)?;
            println!(
                "已创建隔离练习工作区（不修改任何作业文件）：\n\
                 题目 ID  {}\n\
                 标题     [{}] {}\n\
                 题目说明 {}\n\
                 待修源码 {}\n\n\
                 修改源码后运行 `pada practice check {}` 提交沙箱判题。",
                active.drill_id,
                active.language.label(),
                active.title,
                active.problem_file.display(),
                active.source_file.display(),
                active.drill_id
            );
        }
        PracticeCommand::Check {
            id,
            file,
            hint_level,
            sandbox,
        } => {
            let drill = crate::practice::find_drill(&id, None)
                .ok_or_else(|| PadaError::FileNotFound(format!("未找到练习题：{id}")))?;
            let source_path = match file {
                Some(p) => p,
                None => {
                    let ext = match drill.language {
                        Language::Rust => "rs",
                        Language::C => "c",
                        Language::Cpp => "cpp",
                        Language::Python => "py",
                    };
                    store
                        .active_practice_dir()
                        .join(&drill.id)
                        .join(format!("main.{ext}"))
                }
            };
            let code = std::fs::read_to_string(&source_path).map_err(|e| {
                PadaError::FileNotFound(format!(
                    "读取练习源码 {} 失败（可先运行 `pada practice start {}`）: {e}",
                    source_path.display(),
                    drill.id
                ))
            })?;
            let result =
                crate::practice::submit_practice_code(store, drill, &code, hint_level, sandbox)?;
            if !result.compiled {
                println!("✗ 编译/语法检查未通过：\n{}", result.compile_output.trim());
            } else if result.passed_all {
                println!(
                    "✓ 全部通过！({}/{}) 已按提示等级 {} 结算并更新学习画像掌握度。",
                    result.passed_count, result.total_count, hint_level
                );
                if let Ok(nb) = crate::notebook::NotebookStore::load(&store.notebook_path()) {
                    let related: Vec<_> = nb
                        .entries
                        .iter()
                        .filter(|e| {
                            e.status == crate::notebook::MistakeStatus::Open
                                && e.language == drill.language
                                && e.knowledge_points.contains(&drill.knowledge_point)
                        })
                        .collect();
                    if !related.is_empty() {
                        let titles: Vec<&str> = related
                            .iter()
                            .take(3)
                            .map(|e| e.assignment_title.as_str())
                            .collect();
                        println!(
                            "\n关联提醒：错题本中还有 {} 条同知识点的待巩固作业（{}）。\n\
                             现在可以回到原作业修正代码并运行 `/recheck`（或 `pada resume --last`）验证修复！",
                            related.len(),
                            titles.join("、")
                        );
                    }
                }
            } else {
                println!(
                    "✗ 测试通过 {}/{}：",
                    result.passed_count, result.total_count
                );
                for tc in &result.test_results {
                    let icon = if tc.passed { "✓" } else { "✗" };
                    println!("  {icon} {}", tc.name);
                }
            }
        }
    }
    Ok(())
}

fn run_path(language_arg: Option<&str>, store: &DataStore) -> Result<()> {
    let language = match language_arg {
        Some(raw) => crate::language::resolve_language_arg(raw)?.unwrap_or(Language::Rust),
        None => Language::Rust,
    };
    let profile_path = store.learning_profile_path();
    let profile = if profile_path.is_file() {
        crate::memory::KnowledgeProfile::load(&profile_path)?
    } else {
        crate::memory::KnowledgeProfile::default()
    };
    let path = crate::learn::build_learning_path_now(language, &profile);
    print!("{}", crate::learn::format_path_text(&path));
    Ok(())
}

fn run_kb(command: KbCommand, store: &DataStore) -> Result<()> {
    let kb = KbStore::new(store.kb_dir());
    match command {
        KbCommand::Status => {
            let status = kb.status()?;
            println!("知识库目录 {}", status.root.display());
            for lang in &status.languages {
                if !lang.synced {
                    println!(
                        "○ {:<6} ({:<15}) 尚未同步 — 运行 `pada kb sync {}`",
                        lang.language.label(),
                        lang.source_id,
                        lang.source_id
                    );
                    continue;
                }
                println!(
                    "✓ {:<6} ({:<15}) 已同步 · {} 个来源 · {} 个文档块",
                    lang.language.label(),
                    lang.source_id,
                    lang.sources.len(),
                    lang.total_chunks
                );
                for source in &lang.sources {
                    println!(
                        "    - {:<28} {} · {} 块 · 版本 {} · {} · 同步于 {}",
                        source.id,
                        source.url,
                        source.chunks,
                        source.version,
                        source.license,
                        source.synced_at
                    );
                }
            }
            if !status.synced {
                println!(
                    "\n提示：普通作业诊断不会联网；运行 `pada kb sync all` 或单语言来源 ID 后，Level 3+ 提示会自动附带对应语言官方文档。"
                );
            } else {
                println!("\n总计 {} 个离线文档块", status.total_chunks);
            }
            Ok(())
        }
        KbCommand::Sync { source } => {
            let source = source.as_deref().unwrap_or(SOURCE_RUST_OFFICIAL);
            let cancel = Arc::new(AtomicBool::new(false));
            // B-03: 使用非阻塞 poll 取消监听线程，同步结束立即退出不挂死。
            let watcher = NonBlockingCancelWatcher::spawn(Arc::clone(&cancel));
            let result = kb.sync(
                source,
                &mut |message: &str| {
                    // B-28: 直接输出 kb.rs 已节流的进度消息，不再二次丢弃。
                    eprintln!("{message}");
                },
                &cancel,
            );
            watcher.stop();
            let report = match result {
                Ok(report) => report,
                Err(error) => {
                    if matches!(error, PadaError::Cancelled) {
                        eprintln!("同步已取消；已有索引未受影响。");
                    }
                    return Err(error);
                }
            };
            println!(
                "同步完成（{}）：{} 个来源，{} 个文档块，下载 {} 字节。",
                report.source_id,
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
            Ok(())
        }
        KbCommand::Search { query, language } => {
            let lang = crate::language::resolve_language_arg(&language)?.unwrap_or(Language::Rust);
            let trimmed = query.trim();
            let kb_query = parse_search_query(lang, trimmed);
            let hits = kb.search(&kb_query)?;
            if hits.is_empty() {
                let lang_status = kb.status_for_language(lang)?;
                if !lang_status.synced {
                    let src = source_id_for_language(lang);
                    println!(
                        "{} 官方知识库尚未同步。运行 `pada kb sync {src}` 后即可离线检索。",
                        lang.label()
                    );
                } else {
                    println!(
                        "未在 {} 官方知识库中找到与「{trimmed}」相关的条目。",
                        lang.label()
                    );
                }
                return Ok(());
            }
            for (index, hit) in hits.iter().enumerate() {
                println!(
                    "{}. {} — {}\n   来源：{}（版本 {}，许可 {}，评分 {:.1}）\n   {}\n   {}\n",
                    index + 1,
                    hit.section,
                    hit.url,
                    hit.source_name,
                    hit.version,
                    hit.license,
                    hit.score,
                    hit.reason,
                    hit.summary
                );
            }
            Ok(())
        }
    }
}
