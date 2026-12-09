mod http_response_handler;

use crate::http_retry_policy::{
    RetryPolicy, is_retryable_reqwest_error, is_retryable_status, retry_after_header,
};
use async_trait::async_trait;
use drive_api::api_dto::{
    CreateFileDto, CreateFolderDto, DeleteTrashItemRef, DeleteTrashItemsDto, DeviceAsFolderDto,
    DeviceDto, FileSyncDto, FolderSyncDto, GetAvailableWorkspacesResponseDto, GetFileLimitsDto,
    GetFilesSyncResponseDto, GetFoldersSyncResponseDto, GetUserLimitDto, GetUserUsageDto,
    LoginAccessRequest, LoginAccessResponse, LoginRequest, LoginResponse, MoveItemDto,
    MoveItemsToTrashDto, OverrideFileDto, RefreshTokenResponse, RenameFileDto, RenameFolderDto,
    TrashItemRef, WorkspaceCredentialsDto,
};
use drive_api::app_config::AppConfig;
use drive_api::app_error::{AppError, Result};
use drive_api::drive_client::{DriveClient, TokenRefresher};
use http_response_handler::{format_api_error, http_err, parse_json_response};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

#[derive(Clone)]
pub struct DriveClientImpl {
    http: Client,
    base_url: String,
    client_name: String,
    client_version: String,
    desktop_header: String,
    token: Arc<RwLock<Option<String>>>,
    token_refresher: Arc<RwLock<Option<Arc<dyn TokenRefresher>>>>,
    workspace_header: Option<String>,
    retry_policy: RetryPolicy,
}

impl DriveClientImpl {
    pub fn new(config: &AppConfig, token: Option<String>) -> Result<Self> {
        let user_agent = format!("{}/{} (Linux)", config.client_name, config.client_version);
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(60))
            .cookie_store(true)
            .user_agent(user_agent)
            .build()
            .map_err(http_err)?;

        Ok(Self {
            http,
            base_url: config.drive_url.trim_end_matches('/').to_string(),
            client_name: config.client_name.clone(),
            client_version: config.client_version.clone(),
            desktop_header: config.desktop_header.clone(),
            token: Arc::new(RwLock::new(token)),
            token_refresher: Arc::new(RwLock::new(None)),
            workspace_header: None,
            retry_policy: RetryPolicy::from_config(config),
        })
    }

    async fn build_headers(&self, authenticated: bool) -> Result<(HeaderMap, Option<String>)> {
        let mut headers = HeaderMap::new();
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/plain, */*"),
        );
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        headers.insert(
            HeaderName::from_static("internxt-client"),
            HeaderValue::from_str(&self.client_name)
                .map_err(|e| AppError::Config(format!("Invalid client_name header: {e}")))?,
        );
        headers.insert(
            HeaderName::from_static("internxt-version"),
            HeaderValue::from_str(&self.client_version)
                .map_err(|e| AppError::Config(format!("Invalid client_version header: {e}")))?,
        );
        if !self.desktop_header.is_empty() {
            headers.insert(
                HeaderName::from_static("x-internxt-desktop-header"),
                HeaderValue::from_str(&self.desktop_header)
                    .map_err(|e| AppError::Config(format!("Invalid desktop_header: {e}")))?,
            );
        }
        if let Some(ws) = &self.workspace_header {
            headers.insert(
                HeaderName::from_static("x-internxt-workspace"),
                HeaderValue::from_str(ws)
                    .map_err(|e| AppError::Config(format!("Invalid workspace header: {e}")))?,
            );
        }
        let used_token = if authenticated {
            let tok = self
                .token
                .read()
                .await
                .clone()
                .ok_or(AppError::NotAuthenticated)?;
            let bearer = format!("Bearer {tok}");
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&bearer)
                    .map_err(|e| AppError::Auth(format!("Invalid bearer token: {e}")))?,
            );
            Some(tok)
        } else {
            None
        };
        Ok((headers, used_token))
    }

    async fn send_with_retry<F>(
        &self,
        method: &Method,
        path: &str,
        authenticated: bool,
        allow_reauth: bool,
        mut make_req: F,
    ) -> Result<Response>
    where
        F: FnMut(&Client, &str, HeaderMap) -> RequestBuilder,
    {
        let mut attempt = 0u32;
        let mut reauth_attempted = false;

        loop {
            let (headers, used_token) = self.build_headers(authenticated).await?;
            let resp = match make_req(&self.http, &self.base_url, headers).send().await {
                Ok(resp) => resp,
                Err(err) => {
                    if is_retryable_reqwest_error(&err) && attempt < self.retry_policy.max_retries {
                        let delay = self.retry_policy.compute_delay(attempt, None);
                        warn!(
                            method = %method,
                            path,
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            error = %err,
                            "Transient Drive API transport error, retrying"
                        );
                        tokio::time::sleep(delay).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(http_err(err));
                }
            };

            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED
                && authenticated
                && allow_reauth
                && !reauth_attempted
            {
                let refresher = self.token_refresher.read().await.clone();
                if let Some(refresher) = refresher {
                    reauth_attempted = true;
                    match refresher
                        .refresh_on_unauthorized(used_token.as_deref())
                        .await
                    {
                        Ok(()) => {
                            info!(
                                method = %method,
                                path,
                                "Recovered from HTTP 401 via token refresh; retrying request"
                            );
                            continue;
                        }
                        Err(e) => {
                            warn!(
                                method = %method,
                                path,
                                error = %e,
                                "Token refresh after HTTP 401 failed"
                            );
                            return Ok(resp);
                        }
                    }
                }
            }

            if is_retryable_status(status) && attempt < self.retry_policy.max_retries {
                let delay = self
                    .retry_policy
                    .compute_delay(attempt, retry_after_header(resp.headers()));
                warn!(
                    method = %method,
                    path,
                    status = status.as_u16(),
                    attempt = attempt + 1,
                    max_retries = self.retry_policy.max_retries,
                    wait_ms = delay.as_millis() as u64,
                    "Transient Drive API HTTP status, retrying"
                );
                tokio::time::sleep(delay).await;
                attempt += 1;
                continue;
            }

            return Ok(resp);
        }
    }

    async fn json_request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        authenticated: bool,
        query: Option<&[(&str, String)]>,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        self.json_request_opts(method, path, authenticated, true, query, body)
            .await
    }

    async fn json_request_opts<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        authenticated: bool,
        allow_reauth: bool,
        query: Option<&[(&str, String)]>,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let resp = self
            .send_with_retry(
                &method,
                path,
                authenticated,
                allow_reauth,
                |http, _, headers| {
                    let mut req = http.request(method.clone(), &url).headers(headers);
                    if let Some(q) = query {
                        req = req.query(q);
                    }
                    if let Some(b) = &body {
                        req = req.json(b);
                    }
                    req
                },
            )
            .await?;

        parse_json_response(&method, path, resp).await
    }

    async fn empty_request<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        authenticated: bool,
        body: Option<&B>,
    ) -> Result<()> {
        self.empty_request_opts(method, path, authenticated, true, body)
            .await
    }

    async fn empty_request_opts<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        authenticated: bool,
        allow_reauth: bool,
        body: Option<&B>,
    ) -> Result<()> {
        let body_val = match body {
            Some(b) => Some(
                serde_json::to_value(b)
                    .map_err(|e| AppError::Config(format!("Serialize error: {e}")))?,
            ),
            None => None,
        };
        let url = format!("{}{}", self.base_url, path);
        let resp = self
            .send_with_retry(
                &method,
                path,
                authenticated,
                allow_reauth,
                |http, _, headers| {
                    let mut req = http.request(method.clone(), &url).headers(headers);
                    if let Some(b) = &body_val {
                        req = req.json(b);
                    }
                    req
                },
            )
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(AppError::Api {
                status,
                message: format_api_error(&method, path, &text),
            });
        }
        Ok(())
    }
}

#[async_trait]
impl DriveClient for DriveClientImpl {
    fn with_token(&self, token: Option<String>) -> Arc<dyn DriveClient> {
        Arc::new(Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            client_name: self.client_name.clone(),
            client_version: self.client_version.clone(),
            desktop_header: self.desktop_header.clone(),
            token: Arc::new(RwLock::new(token)),
            token_refresher: Arc::new(RwLock::new(None)),
            workspace_header: None,
            retry_policy: self.retry_policy,
        })
    }

    fn with_workspace_header(&self, workspace_header: Option<String>) -> Arc<dyn DriveClient> {
        Arc::new(Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            client_name: self.client_name.clone(),
            client_version: self.client_version.clone(),
            desktop_header: self.desktop_header.clone(),
            token: self.token.clone(),
            token_refresher: self.token_refresher.clone(),
            workspace_header,
            retry_policy: self.retry_policy,
        })
    }

    async fn set_token(&self, new_token: String) {
        let mut guard = self.token.write().await;
        *guard = Some(new_token);
    }

    async fn set_token_refresher(&self, refresher: Arc<dyn TokenRefresher>) {
        let mut guard = self.token_refresher.write().await;
        *guard = Some(refresher);
    }

    async fn auth_login(&self, email: &str) -> Result<LoginResponse> {
        let body = serde_json::to_value(LoginRequest {
            email: email.to_string(),
        })
        .unwrap();
        self.json_request(Method::POST, "/auth/login", false, None, Some(body))
            .await
    }

    async fn auth_login_access(
        &self,
        email: &str,
        encrypted_password_hash: &str,
        tfa: Option<String>,
    ) -> Result<LoginAccessResponse> {
        let body = serde_json::to_value(LoginAccessRequest {
            email: email.to_string(),
            password: encrypted_password_hash.to_string(),
            tfa,
        })
        .unwrap();
        self.json_request(Method::POST, "/auth/login/access", false, None, Some(body))
            .await
    }

    async fn refresh_user(&self) -> Result<RefreshTokenResponse> {
        self.json_request_opts(Method::GET, "/users/refresh", true, false, None, None)
            .await
    }

    async fn logout(&self) -> Result<()> {
        self.empty_request_opts::<serde_json::Value>(Method::GET, "/auth/logout", true, false, None)
            .await
    }

    async fn get_usage(&self) -> Result<GetUserUsageDto> {
        self.json_request(Method::GET, "/users/usage", true, None, None)
            .await
    }

    async fn get_limit(&self) -> Result<GetUserLimitDto> {
        self.json_request(Method::GET, "/users/limit", true, None, None)
            .await
    }

    async fn get_file_limits(&self) -> Result<GetFileLimitsDto> {
        self.json_request(Method::GET, "/files/limits", true, None, None)
            .await
    }

    async fn fetch_folders_sync(
        &self,
        updated_at: Option<&str>,
        cursor: Option<&str>,
        limit: usize,
        workspace_id: Option<&str>,
    ) -> Result<GetFoldersSyncResponseDto> {
        let mut q = vec![("limit", limit.to_string())];
        if let Some(c) = cursor {
            q.push(("cursor", c.to_string()));
            if let Some(u) = updated_at.filter(|u| !u.trim().is_empty()) {
                q.push(("updatedAt", u.to_string()));
            }
        } else {
            let effective_updated_at = updated_at
                .filter(|u| !u.trim().is_empty())
                .unwrap_or("1970-01-01T00:00:00.000Z");
            q.push(("updatedAt", effective_updated_at.to_string()));
        }
        let path = match workspace_id {
            Some(ws) => format!("/workspaces/{ws}/folders/sync"),
            None => "/folders/sync".to_string(),
        };
        debug!(path, ?q, "Fetching folders sync page");
        self.json_request(Method::GET, &path, true, Some(&q), None)
            .await
    }

    async fn fetch_files_sync(
        &self,
        updated_at: Option<&str>,
        cursor: Option<&str>,
        limit: usize,
        workspace_id: Option<&str>,
    ) -> Result<GetFilesSyncResponseDto> {
        let mut q = vec![("limit", limit.to_string())];
        if let Some(c) = cursor {
            q.push(("cursor", c.to_string()));
            if let Some(u) = updated_at.filter(|u| !u.trim().is_empty()) {
                q.push(("updatedAt", u.to_string()));
            }
        } else {
            let effective_updated_at = updated_at
                .filter(|u| !u.trim().is_empty())
                .unwrap_or("1970-01-01T00:00:00.000Z");
            q.push(("updatedAt", effective_updated_at.to_string()));
        }
        let path = match workspace_id {
            Some(ws) => format!("/workspaces/{ws}/files/sync"),
            None => "/files/sync".to_string(),
        };
        debug!(path, ?q, "Fetching files sync page");
        self.json_request(Method::GET, &path, true, Some(&q), None)
            .await
    }

    async fn create_file(&self, dto: &CreateFileDto) -> Result<FileSyncDto> {
        let body = serde_json::to_value(dto).unwrap();
        self.json_request(Method::POST, "/files", true, None, Some(body))
            .await
    }

    async fn override_file(
        &self,
        uuid: &str,
        file_id: Option<&str>,
        size: u64,
        modification_time: Option<&str>,
    ) -> Result<FileSyncDto> {
        let dto = OverrideFileDto {
            file_id: file_id.map(|s| s.to_string()),
            size,
            modification_time: modification_time.map(|s| s.to_string()),
        };
        let body = serde_json::to_value(dto).unwrap();
        self.json_request(
            Method::PUT,
            &format!("/files/{uuid}"),
            true,
            None,
            Some(body),
        )
        .await
    }

    async fn move_file(&self, uuid: &str, destination_folder: &str) -> Result<()> {
        let dto = MoveItemDto {
            destination_folder: destination_folder.to_string(),
        };
        self.empty_request(Method::PATCH, &format!("/files/{uuid}"), true, Some(&dto))
            .await
    }

    async fn rename_file(
        &self,
        uuid: &str,
        plain_name: &str,
        file_type: &str,
    ) -> Result<FileSyncDto> {
        let body = serde_json::to_value(RenameFileDto {
            plain_name: plain_name.to_string(),
            r#type: file_type.to_string(),
        })
        .unwrap();
        self.json_request(
            Method::PUT,
            &format!("/files/{uuid}/meta"),
            true,
            None,
            Some(body),
        )
        .await
    }

    async fn delete_file_content(&self, bucket_id: &str, file_id: &str) -> Result<()> {
        self.empty_request::<serde_json::Value>(
            Method::DELETE,
            &format!("/files/{bucket_id}/{file_id}"),
            true,
            None,
        )
        .await
    }

    async fn create_folder(
        &self,
        parent_folder_uuid: &str,
        plain_name: &str,
    ) -> Result<FolderSyncDto> {
        let body = serde_json::to_value(CreateFolderDto {
            parent_folder_uuid: parent_folder_uuid.to_string(),
            plain_name: plain_name.to_string(),
        })
        .unwrap();
        self.json_request(Method::POST, "/folders", true, None, Some(body))
            .await
    }

    async fn move_folder(&self, uuid: &str, destination_folder: &str) -> Result<FolderSyncDto> {
        let body = serde_json::to_value(MoveItemDto {
            destination_folder: destination_folder.to_string(),
        })
        .unwrap();
        self.json_request(
            Method::PATCH,
            &format!("/folders/{uuid}"),
            true,
            None,
            Some(body),
        )
        .await
    }

    async fn rename_folder(&self, uuid: &str, plain_name: &str) -> Result<FolderSyncDto> {
        let body = serde_json::to_value(RenameFolderDto {
            plain_name: plain_name.to_string(),
        })
        .unwrap();
        self.json_request(
            Method::PUT,
            &format!("/folders/{uuid}/meta"),
            true,
            None,
            Some(body),
        )
        .await
    }

    async fn move_to_trash(&self, item_type: &str, uuid: &str) -> Result<()> {
        let dto = MoveItemsToTrashDto {
            items: vec![TrashItemRef {
                r#type: item_type.to_string(),
                uuid: uuid.to_string(),
            }],
        };
        self.empty_request(Method::POST, "/storage/trash/add", true, Some(&dto))
            .await
    }

    async fn delete_from_trash(&self, item_type: &str, uuid: &str) -> Result<()> {
        let dto = DeleteTrashItemsDto {
            items: vec![DeleteTrashItemRef {
                id: None,
                uuid: uuid.to_string(),
                r#type: item_type.to_string(),
            }],
        };
        self.empty_request(Method::DELETE, "/storage/trash", true, Some(&dto))
            .await
    }

    async fn clear_trash(&self) -> Result<()> {
        self.empty_request::<serde_json::Value>(Method::DELETE, "/storage/trash/all", true, None)
            .await
    }

    async fn list_workspaces(&self) -> Result<GetAvailableWorkspacesResponseDto> {
        self.json_request(Method::GET, "/workspaces", true, None, None)
            .await
    }

    async fn get_workspace_credentials(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceCredentialsDto> {
        self.json_request(
            Method::GET,
            &format!("/workspaces/{workspace_id}/credentials"),
            true,
            None,
            None,
        )
        .await
    }

    async fn get_backup_devices_as_folder(&self) -> Result<Vec<DeviceAsFolderDto>> {
        self.json_request(Method::GET, "/backup/deviceAsFolder", true, None, None)
            .await
    }

    async fn get_backup_devices_v2(&self, limit: usize, offset: usize) -> Result<Vec<DeviceDto>> {
        let q = [("limit", limit.to_string()), ("offset", offset.to_string())];
        self.json_request(Method::GET, "/backup/v2/devices", true, Some(&q), None)
            .await
    }

    async fn fetch_folder_content_folders(
        &self,
        folder_uuid: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<GetFoldersSyncResponseDto> {
        let mut q = vec![("limit", limit.to_string())];
        if let Some(c) = cursor {
            q.push(("cursor", c.to_string()));
        }
        self.json_request(
            Method::GET,
            &format!("/folders/v2/content/{folder_uuid}/folders"),
            true,
            Some(&q),
            None,
        )
        .await
    }

    async fn fetch_folder_content_files(
        &self,
        folder_uuid: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<GetFilesSyncResponseDto> {
        let mut q = vec![("limit", limit.to_string())];
        if let Some(c) = cursor {
            q.push(("cursor", c.to_string()));
        }
        self.json_request(
            Method::GET,
            &format!("/folders/v2/content/{folder_uuid}/files"),
            true,
            Some(&q),
            None,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn exercises_all_drive_client_endpoints_and_headers() {
        let server = MockServer::start().await;
        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, None).unwrap();

        // Missing token on authenticated endpoint fails with NotAuthenticated
        assert!(matches!(
            client.get_usage().await,
            Err(AppError::NotAuthenticated)
        ));

        let authed = client.with_token(Some("tok-1".into()));
        let ws_client = authed.with_workspace_header(Some("ws-hdr".into()));
        ws_client.set_token("tok-2".into()).await;

        let user_json = serde_json::json!({
            "email": "u@e.com",
            "userId": "1",
            "mnemonic": "m",
            "rootFolderId": "rf",
            "uuid": "uu",
            "bridgeUser": "bu",
            "bucket": "bk"
        });
        let file_json = serde_json::json!({
            "uuid": "f1",
            "fileId": "fid1",
            "type": "txt",
            "size": 10,
            "bucket": "bk",
            "folderUuid": "rf",
            "userId": 1,
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
            "plainName": "doc",
            "status": "EXISTS"
        });
        let folder_json = serde_json::json!({
            "uuid": "d1",
            "type": "folder",
            "parentUuid": "rf",
            "userId": 1,
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
            "plainName": "Docs",
            "status": "EXISTS"
        });

        Mock::given(method("POST"))
            .and(path("/auth/login"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"sKey": "salt"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/login/access"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"user": user_json, "newToken": "nt"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/refresh"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"user": user_json, "newToken": "nt2"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/auth/logout"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"drive": 1, "backup": 2, "mail": 0, "total": 3}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/limit"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"maxSpaceBytes": 1000})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/files/limits"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"maxUploadFileSize": 500})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"folders": [folder_json]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws1/folders/sync"))
            .and(header("x-internxt-workspace", "ws-hdr"))
            .and(query_param("updatedAt", "1970-01-01T00:00:00.000Z"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/files/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": [file_json]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws1/files/sync"))
            .and(query_param("updatedAt", "1970-01-01T00:00:00.000Z"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(ResponseTemplate::new(201).set_body_json(file_json.clone()))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/files/f1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(file_json.clone()))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/files/f1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/files/f1/meta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(file_json))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/files/bk/fid1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/folders"))
            .respond_with(ResponseTemplate::new(201).set_body_json(folder_json.clone()))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/folders/d1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(folder_json.clone()))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/folders/d1/meta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(folder_json))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/storage/trash/add"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/storage/trash"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/storage/trash/all"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"availableWorkspaces": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws1/credentials"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "workspaceId": "ws1", "bucket": "wbk", "workspaceUserId": "wu1", "email": "u@e.com",
                "credentials": {"networkPass": "np", "networkUser": "nu"}, "tokenHeader": "th"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/backup/deviceAsFolder"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/backup/v2/devices"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/d1/folders"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/d1/files"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
            )
            .mount(&server)
            .await;

        assert_eq!(authed.auth_login("u@e.com").await.unwrap().s_key, "salt");
        assert_eq!(
            authed
                .auth_login_access("u@e.com", "pw", None)
                .await
                .unwrap()
                .new_token,
            "nt"
        );
        assert_eq!(authed.refresh_user().await.unwrap().new_token, "nt2");
        assert_eq!(authed.get_usage().await.unwrap().total, 3);
        assert_eq!(authed.get_limit().await.unwrap().max_space_bytes, 1000);
        assert_eq!(
            authed.get_file_limits().await.unwrap().max_upload_file_size,
            Some(500)
        );
        assert_eq!(
            authed
                .fetch_folders_sync(Some("t"), Some("c"), 10, None)
                .await
                .unwrap()
                .folders
                .len(),
            1
        );
        assert!(
            ws_client
                .fetch_folders_sync(None, None, 10, Some("ws1"))
                .await
                .unwrap()
                .folders
                .is_empty()
        );
        assert_eq!(
            authed
                .fetch_files_sync(Some("t"), Some("c"), 10, None)
                .await
                .unwrap()
                .files
                .len(),
            1
        );
        assert!(
            ws_client
                .fetch_files_sync(None, None, 10, Some("ws1"))
                .await
                .unwrap()
                .files
                .is_empty()
        );

        let created = authed
            .create_file(&CreateFileDto {
                bucket: "bk".into(),
                file_id: Some("fid1".into()),
                encrypt_version: "03-aes".into(),
                folder_uuid: "rf".into(),
                size: 10,
                plain_name: "doc".into(),
                r#type: Some("txt".into()),
                modification_time: None,
            })
            .await
            .unwrap();
        assert_eq!(created.uuid, "f1");
        assert_eq!(
            authed
                .override_file("f1", Some("fid1"), 10, None)
                .await
                .unwrap()
                .uuid,
            "f1"
        );
        authed.move_file("f1", "d1").await.unwrap();
        assert_eq!(
            authed.rename_file("f1", "doc2", "txt").await.unwrap().uuid,
            "f1"
        );
        authed.delete_file_content("bk", "fid1").await.unwrap();

        assert_eq!(authed.create_folder("rf", "Docs").await.unwrap().uuid, "d1");
        assert_eq!(authed.move_folder("d1", "rf").await.unwrap().uuid, "d1");
        assert_eq!(
            authed.rename_folder("d1", "Docs2").await.unwrap().uuid,
            "d1"
        );

        authed.move_to_trash("file", "f1").await.unwrap();
        authed.delete_from_trash("file", "f1").await.unwrap();
        authed.clear_trash().await.unwrap();

        assert!(
            authed
                .list_workspaces()
                .await
                .unwrap()
                .available_workspaces
                .is_empty()
        );
        assert_eq!(
            authed
                .get_workspace_credentials("ws1")
                .await
                .unwrap()
                .token_header,
            "th"
        );
        assert!(
            authed
                .get_backup_devices_as_folder()
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            authed
                .get_backup_devices_v2(10, 0)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            authed
                .fetch_folder_content_folders("d1", Some("c"), 5)
                .await
                .unwrap()
                .folders
                .is_empty()
        );
        assert!(
            authed
                .fetch_folder_content_files("d1", Some("c"), 5)
                .await
                .unwrap()
                .files
                .is_empty()
        );
        authed.logout().await.unwrap();
    }

    #[tokio::test]
    async fn retries_429_5xx_and_surfaces_empty_request_api_errors() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(ResponseTemplate::new(503).set_body_string("temporarily unavailable"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"drive": 0, "backup": 0, "mail": 0, "total": 0}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/storage/trash/all"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            drive_url: server.uri(),
            upload_max_retries: 3,
            upload_retry_backoff_ms: 0,
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        assert_eq!(client.get_usage().await.unwrap().total, 0);
        assert!(matches!(
            client.clear_trash().await,
            Err(AppError::Api { status: 500, .. })
        ));
    }

    #[tokio::test]
    async fn recovers_once_from_401_via_token_refresher() {
        struct FakeRefresher {
            client: Arc<DriveClientImpl>,
        }
        #[async_trait]
        impl TokenRefresher for FakeRefresher {
            async fn refresh_on_unauthorized(&self, _failed_token: Option<&str>) -> Result<()> {
                self.client.set_token("fresh-tok".into()).await;
                Ok(())
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .and(header("authorization", "Bearer expired-tok"))
            .respond_with(ResponseTemplate::new(401).set_body_string("expired"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .and(header("authorization", "Bearer fresh-tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "drive": 10, "backup": 0, "mail": 0, "total": 10
            })))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            drive_url: server.uri(),
            upload_retry_backoff_ms: 0,
            ..Default::default()
        };
        let client = Arc::new(DriveClientImpl::new(&cfg, Some("expired-tok".into())).unwrap());
        client
            .set_token_refresher(Arc::new(FakeRefresher {
                client: client.clone(),
            }))
            .await;

        assert_eq!(client.get_usage().await.unwrap().total, 10);
    }
}
