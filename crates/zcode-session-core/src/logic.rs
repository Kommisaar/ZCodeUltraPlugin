//! 纯逻辑层：不依赖 SQLite/文件系统/标准输入输出，便于单测。

pub mod guard;
pub mod recall;
pub mod regex_scan;
