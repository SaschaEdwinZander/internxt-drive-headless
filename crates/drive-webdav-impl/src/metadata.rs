use chrono::DateTime;
use dav_server::fs::{DavDirEntry, DavMetaData, FsError, FsFuture, FsResult};
use drive_api::domain_model::{FileRecord, FolderRecord};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::future::ready;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub(crate) enum Node {
    Folder(FolderRecord),
    File(FileRecord),
}

impl DavDirEntry for Node {
    fn name(&self) -> Vec<u8> {
        match self {
            Self::Folder(f) => f.plain_name.as_bytes().to_vec(),
            Self::File(f) => f.full_name().into_bytes(),
        }
    }

    fn metadata(&self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(ready(Ok(Box::new(self.clone()) as Box<dyn DavMetaData>)))
    }
}

fn timestamp(value: &str) -> Option<SystemTime> {
    let date = DateTime::parse_from_rfc3339(value).ok()?;
    (0..253_402_300_800)
        .contains(&date.timestamp())
        .then(|| date.into())
}

impl DavMetaData for Node {
    fn len(&self) -> u64 {
        match self {
            Self::Folder(_) => 0,
            Self::File(f) => f.size.max(0) as u64,
        }
    }

    fn is_dir(&self) -> bool {
        matches!(self, Self::Folder(_))
    }

    fn is_symlink(&self) -> bool {
        false
    }

    fn modified(&self) -> FsResult<SystemTime> {
        let time = match self {
            Self::Folder(f) => timestamp(&f.updated_at),
            Self::File(f) => timestamp(&f.modification_time).or_else(|| timestamp(&f.updated_at)),
        };
        Ok(time.unwrap_or(UNIX_EPOCH))
    }

    fn created(&self) -> FsResult<SystemTime> {
        timestamp(match self {
            Self::Folder(f) => &f.created_at,
            Self::File(f) => &f.created_at,
        })
        .ok_or(FsError::NotImplemented)
    }

    fn etag(&self) -> Option<String> {
        let version = match self {
            Self::Folder(f) => format!("{}\0{}\0{}", f.scope, f.uuid, f.updated_at),
            Self::File(f) => format!(
                "{}\0{}\0{}\0{}\0{}\0{}\0{}",
                f.scope, f.uuid, f.bucket, f.file_id, f.updated_at, f.modification_time, f.size
            ),
        };
        let mut tag = String::with_capacity(64);
        for byte in Sha256::digest(version) {
            write!(tag, "{byte:02x}").ok()?;
        }
        Some(tag)
    }
}
