//! 基础设施层：文件系统、SQLite、参数解析、文本/时间工具与进程隔离。

pub mod args;
pub mod db;
pub mod guard_io;
pub mod paths;
pub mod regex_process;
pub mod text;
pub mod time;
