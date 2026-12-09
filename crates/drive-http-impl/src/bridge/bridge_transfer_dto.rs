use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub(super) struct StartUploadItem {
    pub index: usize,
    pub size: u64,
}

#[derive(Debug, Serialize)]
pub(super) struct StartUploadPayload {
    pub uploads: Vec<StartUploadItem>,
}

#[derive(Debug, Deserialize)]
pub(super) struct StartUploadEntry {
    pub uuid: String,
    pub url: Option<String>,
    pub urls: Option<Vec<String>>,
    #[serde(rename = "UploadId")]
    pub upload_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct StartUploadResponse {
    pub uploads: Vec<StartUploadEntry>,
}

#[derive(Debug, Serialize)]
pub(super) struct UploadedPartRef {
    #[serde(rename = "PartNumber")]
    pub part_number: usize,
    #[serde(rename = "ETag")]
    pub etag: String,
}

#[derive(Debug, Serialize)]
pub(super) struct FinishShard {
    pub hash: String,
    pub uuid: String,
    #[serde(rename = "UploadId", skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<UploadedPartRef>>,
}

#[derive(Debug, Serialize)]
pub(super) struct FinishUploadPayload {
    pub index: String,
    pub shards: Vec<FinishShard>,
}

#[derive(Debug, Deserialize)]
pub(super) struct FinishUploadResponse {
    pub id: String,
}
