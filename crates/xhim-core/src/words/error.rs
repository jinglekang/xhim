use rusqlite::ErrorCode;
use std::{fmt, io::ErrorKind};

/// Only these fixed messages can reach a log, status reply or startup dialog.
/// SQLite errors may carry SQL, file paths and values supplied by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonalError(pub(super) &'static str);

impl PersonalError {
    pub const DISABLED: Self = Self("个人词库未启用");
    pub(super) const DIRECTORY: Self = Self("无法定位本地数据目录");

    pub(super) fn classify(error: &anyhow::Error) -> Self {
        if let Some(fault) = error.downcast_ref::<Self>() {
            return *fault;
        }
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            return Self(match io.kind() {
                ErrorKind::PermissionDenied => "本地数据目录访问被拒绝",
                ErrorKind::StorageFull => "磁盘空间不足",
                _ => "无法访问本地数据目录",
            });
        }
        use ErrorCode::*;
        Self(
            match error
                .downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code())
            {
                Some(NotADatabase | DatabaseCorrupt) => "数据库已损坏或格式无效",
                Some(DatabaseBusy | DatabaseLocked) => "数据库正忙或已锁定",
                Some(ReadOnly) => "数据库只读",
                Some(PermissionDenied | AuthorizationForStatementDenied) => "数据库访问被拒绝",
                Some(CannotOpen) => "无法打开数据库文件",
                Some(SystemIoFailure) => "数据库读写失败",
                Some(DiskFull) => "磁盘空间不足",
                Some(ConstraintViolation) => "数据库约束检查失败",
                Some(OutOfMemory) => "可用内存不足",
                _ => "数据库结构或数据异常",
            },
        )
    }
}

impl fmt::Display for PersonalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PersonalError {}
