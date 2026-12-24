use crate::DriveFs;
use crate::metadata::Node;
use crate::path::fs_error;
use bytes::{Buf, Bytes};
use dav_server::fs::{DavFile, DavMetaData, FsError, FsFuture};
use drive_api::domain_model::FileRecord;
use std::fmt;
use std::future::ready;
use std::io::SeekFrom;

pub(crate) struct Reader {
    pub(crate) fs: DriveFs,
    pub(crate) file: FileRecord,
    pub(crate) version: String,
    pub(crate) offset: u64,
}

impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

impl DavFile for Reader {
    fn metadata(&mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(ready(Ok(
            Box::new(Node::File(self.file.clone())) as Box<dyn DavMetaData>
        )))
    }

    fn read_bytes(&mut self, count: usize) -> FsFuture<'_, Bytes> {
        Box::pin(async move {
            let size = self.file.size as u64;
            let len = size.saturating_sub(self.offset).min(count as u64) as usize;
            if len == 0 {
                return Ok(Bytes::new());
            }
            let target = &self.fs.target;
            let bucket = if self.file.bucket.is_empty() {
                &target.bucket
            } else {
                &self.file.bucket
            };
            let data = self
                .fs
                .cache
                .read_range(
                    target.bridge_client.clone(),
                    &target.bridge_creds,
                    &target.mnemonic,
                    bucket,
                    &self.file.file_id,
                    &self.version,
                    size,
                    self.offset,
                    len,
                )
                .await
                .map_err(fs_error)?;
            if data.is_empty() || data.len() > len {
                return Err(FsError::GeneralFailure);
            }
            self.offset += data.len() as u64;
            Ok(Bytes::from(data))
        })
    }

    fn seek(&mut self, pos: SeekFrom) -> FsFuture<'_, u64> {
        Box::pin(async move {
            self.offset = match pos {
                SeekFrom::Start(offset) => Some(offset),
                SeekFrom::Current(delta) => self.offset.checked_add_signed(delta),
                SeekFrom::End(delta) => (self.file.size as u64).checked_add_signed(delta),
            }
            .ok_or(FsError::Forbidden)?;
            Ok(self.offset)
        })
    }

    fn write_buf(&mut self, _: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        Box::pin(ready(Err(FsError::Forbidden)))
    }

    fn write_bytes(&mut self, _: Bytes) -> FsFuture<'_, ()> {
        Box::pin(ready(Err(FsError::Forbidden)))
    }

    fn flush(&mut self) -> FsFuture<'_, ()> {
        Box::pin(ready(Ok(())))
    }
}
