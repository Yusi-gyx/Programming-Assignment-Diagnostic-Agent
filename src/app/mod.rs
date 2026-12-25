//! 进程内事件驱动应用核心：由 CLI 与 Web SSE 共享，消除子进程正则抓取。

pub mod doctor;
pub mod events;
pub mod session_runner;

pub use doctor::{DoctorCheck, DoctorReport, DoctorStatus, run_doctor_checks};
pub use events::{
    EventSink, InputMode, ModelCallSummary, NoticeLevel, SessionEvent, SessionEventEnvelope,
    StructuredCompileEntry, StructuredTestEntry, TestRunItem, TimingsSnapshot,
};
pub use session_runner::{SessionFlow, SessionOptions, TutorSession};
