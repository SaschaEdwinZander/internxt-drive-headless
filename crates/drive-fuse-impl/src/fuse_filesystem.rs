use crate::fuse_inode_attributes::BLOCK_SIZE_STAT;
use crate::fuse_open_handles::{HandleTable, InodeTable, NodeKind};
use dashmap::DashMap;
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{MountContext, ScopeTarget, VirtualMountSubdir};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::write_staging::WriteStaging;
use fuser::{
    Filesystem, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow,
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
        }
    }

    pub(crate) fn get_target(&self, scope: &str) -> Option<ScopeTarget> {
        self.scopes.get(scope).map(|r| r.value().clone())
    }
}

impl Filesystem for InternxtFsImpl {
    fn lookup(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let Some(name_str) = name.to_str() else {
            reply.error(libc::EINVAL);
            return;
        };
        match self.rt.block_on(self.lookup_impl(parent, name_str)) {
            Ok(attr) => reply.entry(&TTL, &attr, 0),
            Err(errno) => reply.error(errno),
        }
    }

    fn getattr(&mut self, _req: &Request<'_>, ino: u64, _fh: Option<u64>, reply: ReplyAttr) {
        match self.rt.block_on(self.resolve_attr(ino)) {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(errno) => reply.error(errno),
        }
    }

    fn setattr(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<u64>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<u32>,
        reply: ReplyAttr,
    ) {
        match self.rt.block_on(self.setattr_impl(ino, size, mtime, fh)) {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(errno) => reply.error(errno),
        }
    }

    fn opendir(&mut self, _req: &Request<'_>, ino: u64, _flags: i32, reply: ReplyOpen) {
        match self.inodes.get(ino) {
            Some(
                NodeKind::VirtualRoot
                | NodeKind::VirtualTrashDir
                | NodeKind::VirtualBackupsDir
                | NodeKind::VirtualWorkspacesDir
                | NodeKind::DriveFolder { .. }
                | NodeKind::TrashedFolder { .. },
            ) => reply.opened(0, 0),
            Some(_) => reply.error(libc::ENOTDIR),
            None => reply.error(libc::ENOENT),
        }
    }

    fn readdir(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectory,
    ) {
        match self.rt.block_on(self.readdir_impl(ino)) {
            Ok(entries) => {
                for (i, (e_ino, kind, name)) in entries.into_iter().enumerate() {
                    if (i as i64) < offset {
                        continue;
                    }
                    if reply.add(e_ino, (i + 1) as i64, kind, &name) {
                        break;
                    }
                }
                reply.ok();
            }
            Err(errno) => reply.error(errno),
        }
    }

    fn mkdir(
        &mut self,
        _req: &Request<'_>,
        parent: u64,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        reply: ReplyEntry,
    ) {
        let Some(name_str) = name.to_str() else {
            reply.error(libc::EINVAL);
            return;
        };
        match self.rt.block_on(self.mkdir_impl(parent, name_str)) {
            Ok(attr) => reply.entry(&TTL, &attr, 0),
            Err(errno) => reply.error(errno),
        }
    }

    fn rmdir(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        let Some(name_str) = name.to_str() else {
            reply.error(libc::EINVAL);
            return;
        };
        match self.rt.block_on(self.rmdir_impl(parent, name_str)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(errno),
        }
    }

    fn unlink(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        let Some(name_str) = name.to_str() else {
            reply.error(libc::EINVAL);
            return;
        };
        match self.rt.block_on(self.unlink_impl(parent, name_str)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(errno),
        }
    }

    fn rename(
        &mut self,
        _req: &Request<'_>,
        parent: u64,
        name: &OsStr,
        newparent: u64,
        newname: &OsStr,
        flags: u32,
        reply: ReplyEmpty,
    ) {
        let (Some(src_name), Some(dst_name)) = (name.to_str(), newname.to_str()) else {
            reply.error(libc::EINVAL);
            return;
        };
        // RENAME_EXCHANGE (2) is not supported
        if flags & 2 != 0 {
            reply.error(libc::EINVAL);
            return;
        }
        let noreplace = (flags & 1) != 0;
        match self
            .rt
            .block_on(self.rename_impl(parent, src_name, newparent, dst_name, noreplace))
        {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(errno),
        }
    }

    fn create(
        &mut self,
        _req: &Request<'_>,
        parent: u64,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        _flags: i32,
        reply: ReplyCreate,
    ) {
        let Some(name_str) = name.to_str() else {
            reply.error(libc::EINVAL);
            return;
        };
        match self.rt.block_on(self.create_impl(parent, name_str)) {
            Ok((attr, fh)) => reply.created(&TTL, &attr, 0, fh, 0),
            Err(errno) => reply.error(errno),
        }
    }

    fn open(&mut self, _req: &Request<'_>, ino: u64, flags: i32, reply: ReplyOpen) {
        let acc_mode = flags & libc::O_ACCMODE;
        let want_write = acc_mode == libc::O_WRONLY || acc_mode == libc::O_RDWR;
        let truncate = (flags & libc::O_TRUNC) != 0;
        match self.rt.block_on(self.open_impl(ino, want_write, truncate)) {
            Ok(fh) => reply.opened(fh, 0),
            Err(errno) => reply.error(errno),
        }
    }

    fn read(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        fh: u64,
        offset: i64,
        size: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyData,
    ) {
        if offset < 0 {
            reply.error(libc::EINVAL);
            return;
        }
        match self
            .rt
            .block_on(self.read_impl(ino, fh, offset as u64, size))
        {
            Ok(data) => reply.data(&data),
            Err(errno) => reply.error(errno),
        }
    }

    fn write(
        &mut self,
        _req: &Request<'_>,
        _ino: u64,
        fh: u64,
        offset: i64,
        data: &[u8],
        _write_flags: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyWrite,
    ) {
        if offset < 0 {
            reply.error(libc::EINVAL);
            return;
        }
        match self.rt.block_on(self.write_impl(fh, offset as u64, data)) {
            Ok(n) => reply.written(n as u32),
            Err(errno) => reply.error(errno),
        }
    }

    fn flush(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        fh: u64,
        _lock_owner: u64,
        reply: ReplyEmpty,
    ) {
        match self.rt.block_on(self.flush_impl(ino, fh)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(errno),
        }
    }

    fn fsync(&mut self, _req: &Request<'_>, ino: u64, fh: u64, _datasync: bool, reply: ReplyEmpty) {
        match self.rt.block_on(self.fsync_impl(ino, fh)) {
            Ok(()) => reply.ok(),
            Err(errno) => reply.error(errno),
        }
    }

    fn release(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        fh: u64,
        _flags: i32,
        _lock_owner: Option<u64>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.rt.block_on(self.release_impl(ino, fh));
        reply.ok();
    }

    fn statfs(&mut self, _req: &Request<'_>, _ino: u64, reply: ReplyStatfs) {
        let (max_bytes, used_bytes) = self.rt.block_on(self.statfs_impl());
        let bsize = BLOCK_SIZE_STAT as u64;
        let blocks = max_bytes / bsize;
        let free = max_bytes.saturating_sub(used_bytes) / bsize;
        reply.statfs(blocks, free, free, 0, 0, BLOCK_SIZE_STAT, 255, 0);
    }

    fn setxattr(
        &mut self,
        _req: &Request<'_>,
        _ino: u64,
        _name: &OsStr,
        _value: &[u8],
        _flags: i32,
        _position: u32,
        reply: ReplyEmpty,
    ) {
        if self.options.ignore_metadata_errors {
            reply.ok();
        } else {
            reply.error(libc::ENOSYS);
        }
    }

    fn removexattr(&mut self, _req: &Request<'_>, _ino: u64, _name: &OsStr, reply: ReplyEmpty) {
        if self.options.ignore_metadata_errors {
            reply.ok();
        } else {
            reply.error(libc::ENOSYS);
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
