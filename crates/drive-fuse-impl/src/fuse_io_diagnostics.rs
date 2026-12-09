use crate::fuse_filesystem::InternxtFsImpl;
use drive_api::app_error::AppError;
use tracing::{debug, error, info, warn};

#[derive(Debug, Default, Clone)]
pub(crate) struct FuseOpContext<'a> {
    pub op: &'static str,
    pub ino: Option<u64>,
    pub fh: Option<u64>,
    pub name: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub uuid: Option<&'a str>,
    pub session_id: Option<u64>,
}

impl<'a> FuseOpContext<'a> {
    pub(crate) fn new(op: &'static str) -> Self {
        Self {
            op,
            ..Default::default()
        }
    }

    pub(crate) fn ino(mut self, ino: u64) -> Self {
        self.ino = Some(ino);
        self
    }

    pub(crate) fn fh(mut self, fh: u64) -> Self {
        self.fh = Some(fh);
        self
    }

    pub(crate) fn name(mut self, name: &'a str) -> Self {
        self.name = Some(name);
        self
    }

    pub(crate) fn scope(mut self, scope: &'a str) -> Self {
        self.scope = Some(scope);
        self
    }

    pub(crate) fn uuid(mut self, uuid: &'a str) -> Self {
        self.uuid = Some(uuid);
        self
    }

    pub(crate) fn session_id(mut self, session_id: u64) -> Self {
        self.session_id = Some(session_id);
        self
    }
}

pub(crate) fn err_to_errno(err: &AppError) -> i32 {
    match err {
        AppError::NotFound(_) => libc::ENOENT,
        AppError::AlreadyExists(_) => libc::EEXIST,
        AppError::InvalidPath(_) => libc::EINVAL,
        AppError::Api { status: 402, .. } => libc::EFBIG,
        AppError::Api { status: 404, .. } => libc::ENOENT,
        AppError::Api { status: 409, .. } => libc::EEXIST,
        AppError::Api {
            status: 401 | 403, ..
        } => libc::EACCES,
        AppError::Io(e) => e.raw_os_error().unwrap_or(libc::EIO),
        _ => libc::EIO,
    }
}

impl InternxtFsImpl {
    pub(crate) fn map_app_error(&self, ctx: FuseOpContext<'_>, err: AppError) -> i32 {
        let errno = err_to_errno(&err);
        let stats = self.temp_write.stats();
        if errno == libc::EIO {
            error!(
                op = ctx.op,
                errno,
                ino = ?ctx.ino,
                fh = ?ctx.fh,
                name = ?ctx.name,
                scope = ?ctx.scope,
                uuid = ?ctx.uuid,
                session_id = ?ctx.session_id,
                active_sessions = stats.active_sessions,
                staged_bytes = stats.staged_bytes,
                max_staging_bytes = stats.max_bytes,
                error = %err,
                "FUSE operation returned EIO"
            );
        } else if errno == libc::EACCES || errno == libc::EFBIG {
            warn!(
                op = ctx.op,
                errno,
                ino = ?ctx.ino,
                fh = ?ctx.fh,
                name = ?ctx.name,
                scope = ?ctx.scope,
                uuid = ?ctx.uuid,
                session_id = ?ctx.session_id,
                error = %err,
                "FUSE operation failed"
            );
        } else {
            debug!(
                op = ctx.op,
                errno,
                ino = ?ctx.ino,
                fh = ?ctx.fh,
                name = ?ctx.name,
                scope = ?ctx.scope,
                uuid = ?ctx.uuid,
                session_id = ?ctx.session_id,
                error = %err,
                "Mapping AppError to POSIX errno"
            );
        }
        errno
    }

    pub(crate) fn log_missing_target(&self, ctx: FuseOpContext<'_>) -> i32 {
        let stats = self.temp_write.stats();
        error!(
            op = ctx.op,
            errno = libc::EIO,
            ino = ?ctx.ino,
            fh = ?ctx.fh,
            name = ?ctx.name,
            scope = ?ctx.scope,
            uuid = ?ctx.uuid,
            session_id = ?ctx.session_id,
            active_sessions = stats.active_sessions,
            staged_bytes = stats.staged_bytes,
            max_staging_bytes = stats.max_bytes,
            "FUSE operation returned EIO: missing scope target"
        );
        libc::EIO
    }

    pub(crate) fn log_io_lifecycle(&self, ctx: FuseOpContext<'_>, detail: &str) {
        if self.options.fuse_debug_io {
            info!(
                target: "internxt_drive_headless::fuse::io",
                op = ctx.op,
                ino = ?ctx.ino,
                fh = ?ctx.fh,
                name = ?ctx.name,
                scope = ?ctx.scope,
                uuid = ?ctx.uuid,
                session_id = ?ctx.session_id,
                detail,
                "FUSE I/O lifecycle"
            );
        } else {
            debug!(
                target: "internxt_drive_headless::fuse::io",
                op = ctx.op,
                ino = ?ctx.ino,
                fh = ?ctx.fh,
                name = ?ctx.name,
                scope = ?ctx.scope,
                uuid = ?ctx.uuid,
                session_id = ?ctx.session_id,
                detail,
                "FUSE I/O lifecycle"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuse_filesystem::test_helpers::make_fs;

    #[test]
    fn maps_app_errors_to_expected_errnos() {
        assert_eq!(err_to_errno(&AppError::NotFound("x".into())), libc::ENOENT);
        assert_eq!(
            err_to_errno(&AppError::AlreadyExists("x".into())),
            libc::EEXIST
        );
        assert_eq!(
            err_to_errno(&AppError::InvalidPath("x".into())),
            libc::EINVAL
        );
        assert_eq!(
            err_to_errno(&AppError::Api {
                status: 402,
                message: "".into()
            }),
            libc::EFBIG
        );
        assert_eq!(
            err_to_errno(&AppError::Api {
                status: 404,
                message: "".into()
            }),
            libc::ENOENT
        );
        assert_eq!(
            err_to_errno(&AppError::Api {
                status: 409,
                message: "".into()
            }),
            libc::EEXIST
        );
        assert_eq!(
            err_to_errno(&AppError::Api {
                status: 401,
                message: "".into()
            }),
            libc::EACCES
        );
        assert_eq!(
            err_to_errno(&AppError::Api {
                status: 403,
                message: "".into()
            }),
            libc::EACCES
        );
        assert_eq!(
            err_to_errno(&AppError::Io(std::io::Error::from_raw_os_error(
                libc::EPERM
            ))),
            libc::EPERM
        );
        assert_eq!(err_to_errno(&AppError::Bridge("x".into())), libc::EIO);
    }

    #[tokio::test]
    async fn map_app_error_and_missing_target_return_eio() {
        let fix = make_fs("http://127.0.0.1:9", false).await;
        let errno = fix.fs.map_app_error(
            FuseOpContext::new("flush").ino(1001).fh(1).session_id(7),
            AppError::Bridge("timeout".into()),
        );
        assert_eq!(errno, libc::EIO);

        let missing = fix
            .fs
            .log_missing_target(FuseOpContext::new("write").fh(1).scope("unknown"));
        assert_eq!(missing, libc::EIO);
    }
}
