//! rmcp 3.x 协议引擎（Plan 24 P0 Spike）
//!
//! 用官方 rmcp（MCP 2026-07-28 spec）替换自研 JSON-RPC 协议外壳的实验路径。
//! 定位：**薄边界** —— rmcp 只吸收协议层（版本协商 / JSON-RPC 信封 / 批量 /
//! content 序列化），业务逻辑（call_dsqp/call_create_table 等 tools.rs 实现）
//! 原样复用，不做双写。
//!
//! 认证边界：/mcp 旁路（http.rs）先认证（API Key 或 SM9 验签），再按
//! 认证结果构造 Principal 传入本引擎（`with_principal`）；rmcp 自带的 OAuth 层
//! 不启用（feature 未开）。未认证请求到不了这里（旁路 fail-closed）。
//! 身份模型：API Key 持有者 ≡ super_admin（principal.rs 既有等价关系）；
//! SM9 验签 principal 来自验签结果。到达本引擎的请求全部带真实身份。
//!
//! 实现范围：tools（list/call）+ initialize（rmcp 自动协商）。resources/prompts
//! 收割期已决策不实现（rmcp 3.x 已 deprecated，capabilities 只声明 tools——见
//! initialize 处 Wave C 注释）。

use std::borrow::Cow;
use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ExtensionCapabilities, Implementation,
    InitializeResult, JsonObject, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
    ServerCapabilities, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;

use crate::auth::principal::Principal;
use crate::auth::principal_context;

use super::McpServer;

/// PKS-DB 的 rmcp ServerHandler 实现：包装现有 [`McpServer`]。
///
/// 工具分发走 rmcp [`ToolRouter`]（Wave B）：工具元数据（name/description/
/// inputSchema）**单一事实源仍是 [`super::registry::mcp_tools`]**——路由表构造
/// 时从 registry JSON 直接转换，双轨期与旧 /mcp 引擎共用一份定义，零复制零漂移
/// （收割期删 registry 时再迁移为类型化定义）。业务分发完全复用
/// call_dsqp/call_create_table 等（tools*.rs），本层只做 rmcp 类型 ↔
/// serde_json::Value 的边界转换；参数经 `Parameters<Value>` 整体透传（DSQP
/// 9 操作字段集开放演进，不做结构体字段级反序列化——漏列字段会被静默丢弃）。
pub struct PksRmcpHandler {
    inner: Arc<McpServer>,
    /// HTTP 边界认证后的身份；None = anonymous。
    /// 注意：rmcp 运行时自行 spawn worker task 处理请求，边界 task-local 不随
    /// 连接传播（与旧 /mcp 的 dispatch_sm9 scope 注入不同构），故身份存放在
    /// handler 上、call_tool 执行时注入。
    principal: Option<Principal>,
    /// SM9 会话新鲜度快照（敏感操作窗口判定，FreshnessHook 消费）；
    /// API Key 路径无会话语义 = None（钩子见 None 即放行，旧路径同构）。
    auth: Option<principal_context::AuthSnapshot>,
    /// 工具路由表（从 registry 构造；Clone 廉价，内部全 Arc/HashMap）。
    router: ToolRouter<Self>,
}

impl PksRmcpHandler {
    pub fn new(inner: Arc<McpServer>) -> Self {
        Self {
            inner,
            principal: None,
            auth: None,
            router: Self::tool_router(),
        }
    }

    /// 以指定身份执行（测试 / API Key 路径用）。
    pub fn with_principal(inner: Arc<McpServer>, principal: Principal) -> Self {
        Self {
            inner,
            principal: Some(principal),
            auth: None,
            router: Self::tool_router(),
        }
    }

    /// 完整身份（principal + 会话新鲜度快照）—— /mcp 旁路 SM9 路径用。
    pub fn with_identity(
        inner: Arc<McpServer>,
        principal: Principal,
        auth: Option<principal_context::AuthSnapshot>,
    ) -> Self {
        Self {
            inner,
            principal: Some(principal),
            auth,
            router: Self::tool_router(),
        }
    }

    /// registry JSON（2025-11-25 形态）→ rmcp Tool。字段缺失即回退空 schema
    /// （registry 由静态 json! 构成，缺字段属编码错误，宁可少列不出错协议）。
    fn registry_tool(name: &str) -> Tool {
        let v = super::registry::mcp_tools()
            .into_iter()
            .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
            .unwrap_or_else(|| panic!("registry 缺少工具定义: {name}"));
        let schema = v
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"type": "object", "properties": {}}));
        let schema_map = match schema {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let description = v
            .get("description")
            .and_then(|d| d.as_str())
            .map(|s| Cow::Owned(s.to_string()));
        Tool::new_with_raw(name.to_string(), description, Arc::new(schema_map))
    }

    /// 工具路由表：attr（registry 单一事实源）+ 业务方法（tools*.rs 复用）。
    /// handler 返回 `Result<String, String>`：Ok=成功 content，Err 由 rmcp 框架
    /// 自动转 isError=true content（2025-11-25 语义，与旧引擎手工包装一致）。
    fn tool_router() -> ToolRouter<Self> {
        ToolRouter::new()
            .with_route((Self::registry_tool("dsqp_execute"), Self::dsqp_execute))
            .with_route((Self::registry_tool("create_table"), Self::create_table))
            .with_route((Self::registry_tool("list_tables"), Self::list_tables))
            .with_route((Self::registry_tool("get_stats"), Self::get_stats))
            .with_route((Self::registry_tool("admin"), Self::admin))
    }

    /// DSQP v1.5 统一操作入口（9 操作路由，见 registry dsqp_execute schema）。
    ///
    /// P0-A 二层修复（codeview 2026-09-29）：本引擎验证出的真实身份
    /// （`with_principal` 注入：API Key ≡ super_admin / SM9 验签 principal）
    /// 此前只存在字段里从未 scope 进 task-local——call_dsqp 落到"无身份 →
    /// 注入 super_admin"兜底，**任何经 /mcp 执行的 DSQP（含 SM9 受限角色）
    /// 都是超管**。现在执行前把字段身份 + auth 快照 scope 进 task-local，
    /// 与"到达本引擎的请求全部带真实身份"的身份模型注释对齐。
    fn dsqp_execute(&self, Parameters(args): Parameters<Value>) -> Result<String, String> {
        crate::auth::principal_context::scope_with_auth_sync(
            self.principal.clone(),
            self.auth.clone(),
            || self.inner.call_dsqp(&args),
        )
    }

    /// 创建表（注册实体 schema）。
    fn create_table(&self, Parameters(args): Parameters<Value>) -> Result<String, String> {
        self.inner.call_create_table(&args)
    }

    /// 列出所有已注册的表（entity）。
    fn list_tables(&self, _args: Parameters<Value>) -> Result<String, String> {
        self.inner.call_list_tables()
    }

    /// 获取数据库统计信息。
    fn get_stats(&self, _args: Parameters<Value>) -> Result<String, String> {
        self.inner.call_get_stats()
    }

    /// 管理操作：backup / restore。
    fn admin(&self, Parameters(args): Parameters<Value>) -> Result<String, String> {
        self.inner.call_admin(&args)
    }
}

impl ServerHandler for PksRmcpHandler {
    fn initialize(
        &self,
        _request: rmcp::model::InitializeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<InitializeResult, ErrorData>> + Send + '_ {
        // capabilities 只声明真实实现（撒谎修正，plan24 Wave C）：tools 为本引擎
        // 唯一实现的处理器族（resources/prompts 收割期再决策，rmcp 3.x 已 deprecated）；
        // DSQP 自定义能力挂官方 extensions 字段（SEP-1724，2026-07-28 新增）——
        // 与旧 /mcp 引擎的 initialize 平铺字段共用 registry::dsqp_extension_settings
        // 单一事实源，双轨不漂移。
        // 此处声明的 V_2026_07_28 仅作 fallback：rmcp 运行时会在应答前用
        // negotiate_protocol_version 覆盖——客户端请求版本在 KNOWN_VERSIONS
        // （handler 未 override supported_protocol_versions，默认全 5 版本）内
        // 则原样回显（如旧客户端 2025-11-25），否则才回落到此值。
        let mut extensions = ExtensionCapabilities::new();
        let settings: JsonObject =
            serde_json::from_value(super::registry::dsqp_extension_settings())
                .expect("dsqp extension settings 构造（registry 静态 json! 必为 object）");
        extensions.insert(super::registry::DSQP_EXTENSION_ID.to_string(), settings);
        let mut server_info = Implementation::new("pks-db", env!("CARGO_PKG_VERSION"));
        server_info.title = Some("PKS-DB MCP Server".to_string());
        // ServerCapabilities 是 non_exhaustive，走 builder
        let result = InitializeResult::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_extensions_with(extensions)
                .build(),
        )
        .with_server_info(server_info)
        .with_protocol_version(ProtocolVersion::V_2026_07_28);
        std::future::ready(Ok(result))
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + Send + '_ {
        // 与 call 同源：路由表 attr（构造自 registry）直出，list/call 永不漂移
        std::future::ready(Ok(ListToolsResult {
            tools: self.router.list_all(),
            ..Default::default()
        }))
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, ErrorData>> + Send + '_ {
        let router = self.router.clone();
        let principal = self.principal.clone();
        let auth = self.auth.clone();
        async move {
            // 身份注入在 rmcp worker task 内（task-local 不随连接传播，见结构体注释）。
            // principal + auth 快照同时注入（scope_with_auth）：SM9 会话的敏感操作
            // 新鲜度窗口由 FreshnessHook 经 task-local 消费，与 dispatch_sm9 同构。
            // 路由错误语义（MCP spec）：未知工具 = invalid_params 协议错误；
            // 业务错误 = Err(String) → 框架转 isError=true content。
            let ctx = ToolCallContext::new(self, request, context);
            principal_context::scope_with_auth(principal, auth, router.call(ctx)).await
        }
    }
}

/// 共享会话管理器：/mcp 启动时创建一个，跨请求传递给按请求构造的 service
/// （rmcp 会话状态全在 `Arc<LocalSessionManager>` 里，service 本体 Clone 廉价，
/// 同一 manager 构造的多个 service 共享会话——客户端 Mcp-Session-Id 复用成立）。
pub fn shared_session_manager() -> Arc<LocalSessionManager> {
    Arc::new(LocalSessionManager::default())
}

/// 构造 rmcp StreamableHttpService（Tower Service 形态，可挂任意 hyper 路由）。
///
/// 身份随请求传入：HTTP 边界认证（API Key ≡ super_admin / SM9 验签 principal）
/// 后构造，经 `PksRmcpHandler::with_identity` 进入 handler，call_tool 执行时
/// 注入 task-local（rmcp worker task 不继承边界 task-local，见结构体注释）。
///
/// 挂载策略（收割后终态）：/mcp 唯一协议端点（旧自研引擎已删）。旁路在
/// http.rs 截获 /mcp → 认证 → 按请求构造 service；feature 关闭时 /mcp 410。
pub fn build_rmcp_service(
    server: Arc<McpServer>,
    principal: Principal,
    auth: Option<principal_context::AuthSnapshot>,
    session_manager: Arc<LocalSessionManager>,
) -> StreamableHttpService<PksRmcpHandler, LocalSessionManager> {
    StreamableHttpService::new(
        move || {
            Ok(PksRmcpHandler::with_identity(
                Arc::clone(&server),
                principal.clone(),
                auth.clone(),
            ))
        },
        session_manager,
        StreamableHttpServerConfig::default(),
    )
}

/// /mcp 旁路的单请求服务入口：按请求构造 service（身份可变）+ 调用。
///
/// 会话状态全在共享的 `Arc<LocalSessionManager>` 里，每请求新造 service 不影响
/// Mcp-Session-Id 复用。认证/限流/访问记录/会话响应头由调用方（http.rs 旁路）
/// 负责，本函数只做协议服务。
pub async fn serve_rmcp_request<B>(
    req: hyper::Request<B>,
    server: Arc<McpServer>,
    session_manager: Arc<LocalSessionManager>,
    principal: Principal,
    auth: Option<principal_context::AuthSnapshot>,
) -> hyper::Response<
    http_body_util::combinators::BoxBody<hyper::body::Bytes, std::convert::Infallible>,
>
where
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: std::fmt::Display + 'static,
{
    use tower_service::Service as _;
    let mut svc = build_rmcp_service(server, principal, auth, session_manager);
    // Error = Infallible（rmcp BoxResponse 契约），match e {} 消化不可达分支
    svc.call(req).await.unwrap_or_else(|e| match e {})
}
