use crate::fuse_inode_attributes::BLOCK_SIZE_STAT;
use crate::fuse_open_handles::{HandleTable, InodeTable, NodeKind};
use dashmap::DashMap;
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{MountContext, ScopeTarget, VirtualMountSubdir};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::process_lock::{ProcessLockGuard, ProcessLockService, scope_operation_lock_name};
use drive_api::write_staging::WriteStaging;
use fuser::{
    BsdFileFlags, Errno, FileHandle, Filesystem, FopenFlags, Generation, INodeNo, LockOwner,
    OpenAccMode, OpenFlags, RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory,
    ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};
use std::ffi::OsStr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::runtime::Handle;
use tokio::sync::Mutex;

const TTL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct FuseMountOptions {
    pub sync_on_close: bool,
    pub ignore_metadata_errors: bool,
    pub fuse_debug_io: bool,
}

impl Default for FuseMountOptions {
    fn default() -> Self {
        Self {
            sync_on_close: true,
            ignore_metadata_errors: false,
            fuse_debug_io: false,
        }
    }
}

pub struct InternxtFsImpl {
    pub(crate) rt: Handle,
    pub(crate) repo: Arc<dyn MetadataRepository>,
    pub(crate) read_cache: Arc<dyn BlockCache>,
    pub(crate) temp_write: Arc<dyn WriteStaging>,
    pub(crate) inodes: InodeTable,
    pub(crate) handles: HandleTable,
    pub(crate) primary_scope: String,
    pub(crate) primary_root_uuid: String,
    pub(crate) show_virtual_dirs: bool,
    pub(crate) scopes: DashMap<String, ScopeTarget>,
    pub(crate) workspaces: Vec<VirtualMountSubdir>,
    pub(crate) backups: Vec<VirtualMountSubdir>,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) statfs_cache: Mutex<Option<(Instant, u64, u64)>>,
    pub(crate) options: FuseMountOptions,
    pub(crate) process_locks: Option<Arc<dyn ProcessLockService>>,
}

impl InternxtFsImpl {
    pub fn new(
        rt: Handle,
        repo: Arc<dyn MetadataRepository>,
        read_cache: Arc<dyn BlockCache>,
        temp_write: Arc<dyn WriteStaging>,
        ctx: MountContext,
    ) -> Self {
        Self::new_with_options(
            rt,
            repo,
            read_cache,
            temp_write,
            ctx,
            FuseMountOptions::default(),
        )
    }

    pub fn new_with_options(
        rt: Handle,
        repo: Arc<dyn MetadataRepository>,
        read_cache: Arc<dyn BlockCache>,
        temp_write: Arc<dyn WriteStaging>,
        ctx: MountContext,
        options: FuseMountOptions,
    ) -> Self {
        Self::new_with_optional_process_locks(rt, repo, read_cache, temp_write, ctx, options, None)
    }

    pub fn new_with_options_and_process_locks(
        rt: Handle,
        repo: Arc<dyn MetadataRepository>,
        read_cache: Arc<dyn BlockCache>,
        temp_write: Arc<dyn WriteStaging>,
        ctx: MountContext,
        options: FuseMountOptions,
        process_locks: Arc<dyn ProcessLockService>,
    ) -> Self {
        Self::new_with_optional_process_locks(
            rt,
            repo,
            read_cache,
            temp_write,
            ctx,
            options,
            Some(process_locks),
        )
    }

    fn new_with_optional_process_locks(
        rt: Handle,
        repo: Arc<dyn MetadataRepository>,
        read_cache: Arc<dyn BlockCache>,
        temp_write: Arc<dyn WriteStaging>,
        ctx: MountContext,
        options: FuseMountOptions,
        process_locks: Option<Arc<dyn ProcessLockService>>,
    ) -> Self {
        let scopes = DashMap::new();
        for t in ctx.targets {
            scopes.insert(t.scope.clone(), t);
        }
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        Self {
            rt,
            repo,
            read_cache,
            temp_write,
            inodes: InodeTable::new(),
            handles: HandleTable::new(),
            primary_scope: ctx.primary_scope,
            primary_root_uuid: ctx.primary_root_uuid,
            show_virtual_dirs: ctx.show_virtual_dirs,
            scopes,
            workspaces: ctx.workspace_subdirs,
            backups: ctx.backup_subdirs,
            uid,
            gid,
            statfs_cache: Mutex::new(None),
            options,
            process_locks,
        }
    }

    pub(crate) async fn acquire_scope_operation_lock(
        &self,
        scope: &str,
    ) -> drive_api::app_error::Result<Option<Box<dyn ProcessLockGuard>>> {
        let Some(process_locks) = &self.process_locks else {
            return Ok(None);
        };
        loop {
            if let Some(guard) = process_locks.try_lock(&scope_operation_lock_name(scope))? {
                return Ok(Some(guard));
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    pub(crate) fn get_target(&self, scope: &str) -> Option<ScopeTarget> {
        self.scopes.get(scope).map(|r| r.value().clone())
    }
}

impl Filesystem for InternxtFsImpl {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let Some(name_str) = name.to_str() else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.rt.block_on(self.lookup_impl(parent.0, name_str)) {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.rt.block_on(self.resolve_attr(ino.0)) {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        match self
            .rt
            .block_on(self.setattr_impl(ino.0, size, mtime, fh.map(|h| h.0)))
        {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        match self.inodes.get(ino.0) {
            Some(
                NodeKind::VirtualRoot
                | NodeKind::VirtualTrashDir
                | NodeKind::VirtualBackupsDir
                | NodeKind::VirtualWorkspacesDir
                | NodeKind::DriveFolder { .. }
                | NodeKind::TrashedFolder { .. },
            ) => reply.opened(FileHandle(0), FopenFlags::empty()),
            Some(_) => reply.error(Errno::ENOTDIR),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        match self.rt.block_on(self.readdir_impl(ino.0)) {
            Ok(entries) => {
                for (i, (e_ino, kind, name)) in entries.into_iter().enumerate() {
                    if (i as u64) < offset {
                        continue;
                    }
                    if reply.add(INodeNo(e_ino), (i + 1) as u64, kind, &name) {
                        break;
                    }
                }
                reply.ok();
            }
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn mkdir(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        reply: ReplyEntry,
    ) {
        let Some(name_str) = name.to_str() else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.rt.block_on(self.mkdir_impl(parent.0, name_str)) {
            Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let Some(name_str) = name.to_str() else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.rt.block_on(self.rmdir_impl(parent.0, name_str)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let Some(name_str) = name.to_str() else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.rt.block_on(self.unlink_impl(parent.0, name_str)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        let (Some(src_name), Some(dst_name)) = (name.to_str(), newname.to_str()) else {
            reply.error(Errno::EINVAL);
            return;
        };
        // RENAME_EXCHANGE is not supported
        if flags.contains(RenameFlags::RENAME_EXCHANGE) {
            reply.error(Errno::EINVAL);
            return;
        }
        let noreplace = flags.contains(RenameFlags::RENAME_NOREPLACE);
        match self.rt.block_on(self.rename_impl(
            parent.0,
            src_name,
            newparent.0,
            dst_name,
            noreplace,
        )) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        _flags: i32,
        reply: ReplyCreate,
    ) {
        let Some(name_str) = name.to_str() else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.rt.block_on(self.create_impl(parent.0, name_str)) {
            Ok((attr, fh)) => reply.created(
                &TTL,
                &attr,
                Generation(0),
                FileHandle(fh),
                FopenFlags::empty(),
            ),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        let acc_mode = flags.acc_mode();
        let want_write = matches!(acc_mode, OpenAccMode::O_WRONLY | OpenAccMode::O_RDWR);
        let truncate = (flags.0 & libc::O_TRUNC) != 0;
        match self
            .rt
            .block_on(self.open_impl(ino.0, want_write, truncate))
        {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        match self.rt.block_on(self.read_impl(ino.0, fh.0, offset, size)) {
            Ok(data) => reply.data(&data),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        match self.rt.block_on(self.write_impl(fh.0, offset, data)) {
            Ok(n) => reply.written(n as u32),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        match self.rt.block_on(self.flush_impl(ino.0, fh.0)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn fsync(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        match self.rt.block_on(self.fsync_impl(ino.0, fh.0)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(Errno::from_i32(errno)),
        }
    }

    fn release(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.rt.block_on(self.release_impl(ino.0, fh.0));
        reply.ok();
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        let (max_bytes, used_bytes) = self.rt.block_on(self.statfs_impl());
        let bsize = BLOCK_SIZE_STAT as u64;
        let blocks = max_bytes / bsize;
        let free = max_bytes.saturating_sub(used_bytes) / bsize;
        reply.statfs(blocks, free, free, 0, 0, BLOCK_SIZE_STAT, 255, 0);
    }

    fn setxattr(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _name: &OsStr,
        _value: &[u8],
        _flags: i32,
        _position: u32,
        reply: ReplyEmpty,
    ) {
        if self.options.ignore_metadata_errors {
            reply.ok();
        } else {
            reply.error(Errno::ENOSYS);
        }
    }

    fn removexattr(&self, _req: &Request, _ino: INodeNo, _name: &OsStr, reply: ReplyEmpty) {
        if self.options.ignore_metadata_errors {
            reply.ok();
        } else {
            reply.error(Errno::ENOSYS);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;
    use drive_api::app_config::AppConfig;
    use drive_api::domain_model::{
        BridgeCredentials, SCOPE_PERSONAL, ScopeTarget, VirtualMountSubdir,
    };
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use drive_storage_impl::{BlockCacheImpl, WriteStagingImpl};
    use tempfile::TempDir;

    pub(crate) const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    pub(crate) const BUCKET_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";

    pub(crate) struct FsFixture {
        pub fs: InternxtFsImpl,
        pub repo: Arc<MetadataRepositoryImpl>,
        pub _tmp: TempDir,
    }

    pub(crate) async fn make_fs(base_url: &str, show_virtual_dirs: bool) -> FsFixture {
        make_fs_with_options(base_url, show_virtual_dirs, FuseMountOptions::default()).await
    }

    pub(crate) async fn make_fs_with_options(
        base_url: &str,
        show_virtual_dirs: bool,
        options: FuseMountOptions,
    ) -> FsFixture {
        let tmp = TempDir::new().unwrap();
        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();
        let cache: Arc<dyn BlockCache> = Arc::new(
            BlockCacheImpl::new(tmp.path().join("cache"), 64 * 1024, 0, 1024 * 1024).unwrap(),
        );
        let staging: Arc<dyn WriteStaging> =
            Arc::new(WriteStagingImpl::new(tmp.path().join("staging"), 2).unwrap());

        let cfg = AppConfig {
            drive_url: base_url.to_string(),
            bridge_url: base_url.to_string(),
            upload_max_retries: 1,
            upload_retry_backoff_ms: 5,
            ..Default::default()
        };
        let drive_client = Arc::new(DriveClientImpl::new(&cfg, Some("tok".into())).unwrap());
        let bridge_client = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());

        let ws_target = ScopeTarget {
            scope: "workspace:ws-1".into(),
            root_uuid: "ws-root-1".into(),
            bucket: BUCKET_ID.into(),
            workspace_id: Some("ws-1".into()),
            drive_client: drive_client.clone(),
            bridge_client: bridge_client.clone(),
            bridge_creds: BridgeCredentials {
                bridge_user: "u".into(),
                bridge_pass: "p".into(),
            },
            mnemonic: MNEMONIC.into(),
            read_only: false,
        };
        let bk_target = ScopeTarget {
            scope: "backup:dev-1".into(),
            root_uuid: "bk-root-1".into(),
            bucket: BUCKET_ID.into(),
            workspace_id: None,
            drive_client: drive_client.clone(),
            bridge_client: bridge_client.clone(),
            bridge_creds: BridgeCredentials {
                bridge_user: "u".into(),
                bridge_pass: "p".into(),
            },
            mnemonic: MNEMONIC.into(),
            read_only: true,
        };
        let personal_target = ScopeTarget {
            scope: SCOPE_PERSONAL.into(),
            root_uuid: "root-1".into(),
            bucket: BUCKET_ID.into(),
            workspace_id: None,
            drive_client,
            bridge_client,
            bridge_creds: BridgeCredentials {
                bridge_user: "u".into(),
                bridge_pass: "p".into(),
            },
            mnemonic: MNEMONIC.into(),
            read_only: false,
        };

        let ctx = MountContext {
            primary_scope: SCOPE_PERSONAL.into(),
            primary_root_uuid: "root-1".into(),
            show_virtual_dirs,
            initial_workspace_name: None,
            targets: vec![personal_target, ws_target, bk_target],
            workspace_subdirs: vec![VirtualMountSubdir {
                name: "Team".into(),
                scope: "workspace:ws-1".into(),
                root_uuid: "ws-root-1".into(),
            }],
            backup_subdirs: vec![VirtualMountSubdir {
                name: "Laptop".into(),
                scope: "backup:dev-1".into(),
                root_uuid: "bk-root-1".into(),
            }],
        };

        let fs = InternxtFsImpl::new_with_options(
            Handle::current(),
            repo.clone(),
            cache,
            staging,
            ctx,
            options,
        );
        FsFixture {
            fs,
            repo,
            _tmp: tmp,
        }
    }
}
