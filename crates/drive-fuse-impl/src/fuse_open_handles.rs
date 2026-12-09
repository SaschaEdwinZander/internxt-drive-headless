use dashmap::DashMap;
use drive_api::domain_model::FileRecord;
use std::sync::atomic::{AtomicU64, Ordering};

pub const INO_ROOT: u64 = 1;
pub const INO_TRASH: u64 = 2;
pub const INO_BACKUPS: u64 = 4;
pub const INO_WORKSPACES: u64 = 5;
const FIRST_DYNAMIC_INO: u64 = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeKind {
    VirtualRoot,
    VirtualTrashDir,
    VirtualBackupsDir,
    VirtualWorkspacesDir,
    DriveFolder {
        scope: String,
        uuid: String,
        read_only: bool,
    },
    DriveFile {
        scope: String,
        uuid: String,
        read_only: bool,
    },
    PendingFile {
        session_id: u64,
    },
    TrashedFolder {
        scope: String,
        uuid: String,
    },
    TrashedFile {
        scope: String,
        uuid: String,
    },
}

pub struct InodeTable {
    next_ino: AtomicU64,
    ino_to_node: DashMap<u64, NodeKind>,
    folder_to_ino: DashMap<(String, String), u64>,
    file_to_ino: DashMap<(String, String), u64>,
    pending_to_ino: DashMap<u64, u64>,
    trash_folder_to_ino: DashMap<(String, String), u64>,
    trash_file_to_ino: DashMap<(String, String), u64>,
}

impl Default for InodeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl InodeTable {
    pub fn new() -> Self {
        let tbl = Self {
            next_ino: AtomicU64::new(FIRST_DYNAMIC_INO),
            ino_to_node: DashMap::new(),
            folder_to_ino: DashMap::new(),
            file_to_ino: DashMap::new(),
            pending_to_ino: DashMap::new(),
            trash_folder_to_ino: DashMap::new(),
            trash_file_to_ino: DashMap::new(),
        };
        tbl.ino_to_node.insert(INO_ROOT, NodeKind::VirtualRoot);
        tbl.ino_to_node.insert(INO_TRASH, NodeKind::VirtualTrashDir);
        tbl.ino_to_node
            .insert(INO_BACKUPS, NodeKind::VirtualBackupsDir);
        tbl.ino_to_node
            .insert(INO_WORKSPACES, NodeKind::VirtualWorkspacesDir);
        tbl
    }

    pub fn get(&self, ino: u64) -> Option<NodeKind> {
        self.ino_to_node.get(&ino).map(|r| r.value().clone())
    }

    pub fn get_or_insert_folder(&self, scope: &str, uuid: &str, read_only: bool) -> u64 {
        let key = (scope.to_string(), uuid.to_string());
        if let Some(ino) = self.folder_to_ino.get(&key) {
            return *ino;
        }
        let ino = self.next_ino.fetch_add(1, Ordering::Relaxed);
        *self.folder_to_ino.entry(key).or_insert_with(|| {
            self.ino_to_node.insert(
                ino,
                NodeKind::DriveFolder {
                    scope: scope.to_string(),
                    uuid: uuid.to_string(),
                    read_only,
                },
            );
            ino
        })
    }

    pub fn get_or_insert_file(&self, scope: &str, uuid: &str, read_only: bool) -> u64 {
        let key = (scope.to_string(), uuid.to_string());
        if let Some(ino) = self.file_to_ino.get(&key) {
            return *ino;
        }
        let ino = self.next_ino.fetch_add(1, Ordering::Relaxed);
        *self.file_to_ino.entry(key).or_insert_with(|| {
            self.ino_to_node.insert(
                ino,
                NodeKind::DriveFile {
                    scope: scope.to_string(),
                    uuid: uuid.to_string(),
                    read_only,
                },
            );
            ino
        })
    }

    pub fn get_or_insert_pending(&self, session_id: u64) -> u64 {
        if let Some(ino) = self.pending_to_ino.get(&session_id) {
            return *ino;
        }
        let ino = self.next_ino.fetch_add(1, Ordering::Relaxed);
        *self.pending_to_ino.entry(session_id).or_insert_with(|| {
            self.ino_to_node
                .insert(ino, NodeKind::PendingFile { session_id });
            ino
        })
    }

    pub fn promote_pending_to_file(
        &self,
        session_id: u64,
        scope: &str,
        uuid: &str,
        read_only: bool,
    ) -> Option<u64> {
        let (_, ino) = self.pending_to_ino.remove(&session_id)?;
        let key = (scope.to_string(), uuid.to_string());
        self.file_to_ino.insert(key, ino);
        self.ino_to_node.insert(
            ino,
            NodeKind::DriveFile {
                scope: scope.to_string(),
                uuid: uuid.to_string(),
                read_only,
            },
        );
        Some(ino)
    }

    pub fn get_or_insert_trashed_folder(&self, scope: &str, uuid: &str) -> u64 {
        let key = (scope.to_string(), uuid.to_string());
        if let Some(ino) = self.trash_folder_to_ino.get(&key) {
            return *ino;
        }
        let ino = self.next_ino.fetch_add(1, Ordering::Relaxed);
        *self.trash_folder_to_ino.entry(key).or_insert_with(|| {
            self.ino_to_node.insert(
                ino,
                NodeKind::TrashedFolder {
                    scope: scope.to_string(),
                    uuid: uuid.to_string(),
                },
            );
            ino
        })
    }

    pub fn get_or_insert_trashed_file(&self, scope: &str, uuid: &str) -> u64 {
        let key = (scope.to_string(), uuid.to_string());
        if let Some(ino) = self.trash_file_to_ino.get(&key) {
            return *ino;
        }
        let ino = self.next_ino.fetch_add(1, Ordering::Relaxed);
        *self.trash_file_to_ino.entry(key).or_insert_with(|| {
            self.ino_to_node.insert(
                ino,
                NodeKind::TrashedFile {
                    scope: scope.to_string(),
                    uuid: uuid.to_string(),
                },
            );
            ino
        })
    }

    pub fn remove_folder(&self, scope: &str, uuid: &str) {
        if let Some((_, ino)) = self
            .folder_to_ino
            .remove(&(scope.to_string(), uuid.to_string()))
        {
            self.ino_to_node.remove(&ino);
        }
    }

    pub fn remove_file(&self, scope: &str, uuid: &str) {
        if let Some((_, ino)) = self
            .file_to_ino
            .remove(&(scope.to_string(), uuid.to_string()))
        {
            self.ino_to_node.remove(&ino);
        }
    }

    pub fn remove_pending(&self, session_id: u64) {
        if let Some((_, ino)) = self.pending_to_ino.remove(&session_id) {
            self.ino_to_node.remove(&ino);
        }
    }
}

#[derive(Clone)]
pub struct OpenHandle {
    pub ino: u64,
    pub scope: String,
    pub read_only: bool,
    pub staging_session_id: Option<u64>,
    pub file_record: Option<FileRecord>,
    pub flush_failed: bool,
}

pub struct HandleTable {
    next_fh: AtomicU64,
    handles: DashMap<u64, OpenHandle>,
}

impl Default for HandleTable {
    fn default() -> Self {
        Self::new()
    }
}

impl HandleTable {
    pub fn new() -> Self {
        Self {
            next_fh: AtomicU64::new(1),
            handles: DashMap::new(),
        }
    }

    pub fn insert(&self, handle: OpenHandle) -> u64 {
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        self.handles.insert(fh, handle);
        fh
    }

    pub fn get(&self, fh: u64) -> Option<OpenHandle> {
        self.handles.get(&fh).map(|r| r.value().clone())
    }

    pub fn update_record(&self, fh: u64, rec: FileRecord) {
        if let Some(mut h) = self.handles.get_mut(&fh) {
            h.file_record = Some(rec);
        }
    }

    pub fn mark_flush_failed(&self, fh: u64) {
        if let Some(mut h) = self.handles.get_mut(&fh) {
            h.flush_failed = true;
        }
    }

    pub fn find_staging_for_ino(&self, ino: u64) -> Option<u64> {
        for entry in self.handles.iter() {
            if entry.ino == ino
                && let Some(sid) = entry.staging_session_id
            {
                return Some(sid);
            }
        }
        None
    }

    pub fn remove(&self, fh: u64) -> Option<OpenHandle> {
        self.handles.remove(&fh).map(|(_, v)| v)
    }

    pub fn count_using_session(&self, session_id: u64) -> usize {
        self.handles
            .iter()
            .filter(|e| e.staging_session_id == Some(session_id))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inode_table_maps_inserts_promotes_and_removes() {
        let tbl = InodeTable::default();
        assert_eq!(tbl.get(INO_ROOT), Some(NodeKind::VirtualRoot));
        assert_eq!(tbl.get(INO_TRASH), Some(NodeKind::VirtualTrashDir));
        assert_eq!(tbl.get(INO_BACKUPS), Some(NodeKind::VirtualBackupsDir));
        assert_eq!(
            tbl.get(INO_WORKSPACES),
            Some(NodeKind::VirtualWorkspacesDir)
        );
        assert!(tbl.get(999_999).is_none());

        let f_ino = tbl.get_or_insert_folder("personal", "dir-1", false);
        assert_eq!(tbl.get_or_insert_folder("personal", "dir-1", false), f_ino);
        assert!(matches!(tbl.get(f_ino), Some(NodeKind::DriveFolder { .. })));

        let file_ino = tbl.get_or_insert_file("personal", "file-1", true);
        assert_eq!(tbl.get_or_insert_file("personal", "file-1", true), file_ino);
        assert!(matches!(
            tbl.get(file_ino),
            Some(NodeKind::DriveFile {
                read_only: true,
                ..
            })
        ));

        let pend_ino = tbl.get_or_insert_pending(7);
        assert_eq!(tbl.get_or_insert_pending(7), pend_ino);
        assert_eq!(
            tbl.get(pend_ino),
            Some(NodeKind::PendingFile { session_id: 7 })
        );
        assert_eq!(
            tbl.promote_pending_to_file(7, "personal", "file-7", false),
            Some(pend_ino)
        );
        assert_eq!(
            tbl.get(pend_ino),
            Some(NodeKind::DriveFile {
                scope: "personal".into(),
                uuid: "file-7".into(),
                read_only: false,
            })
        );
        assert!(
            tbl.promote_pending_to_file(7, "personal", "x", false)
                .is_none()
        );

        let p2 = tbl.get_or_insert_pending(8);
        tbl.remove_pending(8);
        assert!(tbl.get(p2).is_none());

        let tf = tbl.get_or_insert_trashed_folder("personal", "tf-1");
        assert_eq!(tbl.get_or_insert_trashed_folder("personal", "tf-1"), tf);
        let tfile = tbl.get_or_insert_trashed_file("personal", "tfile-1");
        assert_eq!(tbl.get_or_insert_trashed_file("personal", "tfile-1"), tfile);

        tbl.remove_folder("personal", "dir-1");
        assert!(tbl.get(f_ino).is_none());
        tbl.remove_file("personal", "file-1");
        assert!(tbl.get(file_ino).is_none());
    }

    #[test]
    fn handle_table_tracks_and_counts_handles() {
        let tbl = HandleTable::default();
        let fh1 = tbl.insert(OpenHandle {
            ino: 1001,
            scope: "personal".into(),
            read_only: false,
            staging_session_id: Some(42),
            file_record: None,
            flush_failed: false,
        });
        let fh2 = tbl.insert(OpenHandle {
            ino: 1001,
            scope: "personal".into(),
            read_only: false,
            staging_session_id: Some(42),
            file_record: None,
            flush_failed: false,
        });
        assert_eq!(tbl.count_using_session(42), 2);
        assert_eq!(tbl.find_staging_for_ino(1001), Some(42));
        assert!(tbl.find_staging_for_ino(9999).is_none());

        let rec = FileRecord {
            scope: "personal".into(),
            uuid: "u1".into(),
            file_id: "fid".into(),
            ext: "txt".into(),
            size: 3,
            bucket: "b".into(),
            folder_uuid: "r".into(),
            modification_time: "2026-01-01T00:00:00Z".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            plain_name: "a".into(),
            status: "EXISTS".into(),
        };
        tbl.update_record(fh1, rec.clone());
        assert_eq!(tbl.get(fh1).unwrap().file_record.unwrap().uuid, "u1");
        assert!(tbl.remove(fh2).is_some());
        assert_eq!(tbl.count_using_session(42), 1);
    }
}
