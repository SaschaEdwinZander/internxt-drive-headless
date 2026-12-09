#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTransportMode {
    #[default]
    Stdio,
    Http,
}

#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub transport: McpTransportMode,
    pub bind_addr: String,
    pub auth_token: Option<String>,
    pub no_auth: bool,
    pub allowed_hosts: Vec<String>,
    pub enable_writing: bool,
    pub allow_destructive: bool,
    pub max_read_bytes: usize,
    pub default_workspace: Option<String>,
    pub no_sync: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            transport: McpTransportMode::Stdio,
            bind_addr: "127.0.0.1:8080".to_string(),
            auth_token: None,
            no_auth: false,
            allowed_hosts: Vec::new(),
            enable_writing: false,
            allow_destructive: false,
            max_read_bytes: 1_048_576,
            default_workspace: None,
            no_sync: false,
        }
    }
}
