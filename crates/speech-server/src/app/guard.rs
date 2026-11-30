//! Кто может управлять студией: только её окно и агенты этого компьютера. Проверка стоит на всём роутере
//! (API, SPA и всё, что появится), а не на отдельных ручках: простые запросы без preflight (multipart,
//! form-POST) выполняются при любом CORS, браузер лишь не отдаёт ответ странице.
//!
//! Режима два. Локальный (по умолчанию, `SPEECH_STUDIO_BIND` не задан или петля) — как раньше: окно студии и
//! агенты этой машины, чужим страницам отказ. Сетевой (`SPEECH_STUDIO_BIND` вне петли) — к тем же локальным
//! запросам добавляются удалённые, но только с общим токеном (`SPEECH_STUDIO_TOKEN`), а браузеру ещё и с
//! источника из `SPEECH_STUDIO_ALLOWED_ORIGINS`. Токен приходит тремя способами: `Authorization: Bearer`,
//! `X-Speech-Token`, а для страницы в браузере — cookie, которую ставит `GET /login?token=…`; сама страница
//! при этом не меняется, потому что браузер прикладывает cookie к своим же запросам.

use std::net::IpAddr;
use std::sync::OnceLock;

use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer};

const LOCAL_HOSTS: [&str; 4] = ["localhost", "127.0.0.1", "[::1]", "tauri.localhost"];

/// Имя cookie, которой `/login` передаёт токен браузеру: страница шлёт её сама, без правок во фронтенде.
pub(crate) const TOKEN_COOKIE: &str = "speech_token";

/// Кому открыт API: локальный или сетевой режим, общий токен и источники браузера, которым разрешён CORS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// Адрес прослушивания из `SPEECH_STUDIO_BIND`.
    bind: IpAddr,
    /// Слушаем не только петлю: удалённые запросы возможны и требуют токен.
    network: bool,
    /// Общий токен доступа; пустой — токена нет (только локальный режим).
    token: Option<String>,
    /// Источники браузера, которым разрешён доступ к API с другого адреса.
    origins: Vec<String>,
}

impl Access {
    /// Режим по значениям переменных: адрес прослушивания решает, сетевой ли это режим.
    pub fn new(bind: IpAddr, token: Option<&str>, origins: &str) -> Result<Access, String> {
        let token = token.map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let network = !bind.is_loopback();
        if network && token.is_none() {
            return Err(t!(
                "service-network-no-token",
                bind = bind.to_string(),
                env = crate::app::service::TOKEN_ENV
            ));
        }
        Ok(Access { bind, network, token, origins: parse_origins(origins)? })
    }

    /// Режим из настроек запуска: файл настроек, затем переменные окружения.
    /// Неразборчивое значение — понятная ошибка, а не молчаливый дефолт.
    pub fn from_env() -> Result<Access, String> {
        let settings = crate::app::service::settings();
        let bind = settings.bind()?;
        let token = settings.token();
        let origins = settings.allowed_origins().join(",");
        Access::new(bind, token.as_deref(), &origins)
    }

    /// Локальный режим без токена: поведение по умолчанию.
    fn local() -> Access {
        Access { bind: IpAddr::from([127, 0, 0, 1]), network: false, token: None, origins: Vec::new() }
    }

    pub fn bind(&self) -> IpAddr {
        self.bind
    }

    pub fn network(&self) -> bool {
        self.network
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn origins(&self) -> &[String] {
        &self.origins
    }

    /// Источник браузера допустим: localhost/окно студии или один из разрешённых адресов.
    fn origin_allowed(&self, origin: &str) -> bool {
        let given = origin.trim_end_matches('/');
        local_origin_value_str(given)
            || self.origins.iter().any(|allowed| allowed == given)
            // Своя же страница, открытая по сетевому адресу, — законный источник: браузер
            // присылает адрес, по которому он подключился. Иначе интерфейс, разданный этим
            // сервером, сам себе отвечал бы отказом и не отрисовывался.
            || serves_own_page(given)
    }

    /// Запрос принёс верный токен — в заголовке или в cookie.
    fn token_matches(&self, headers: &HeaderMap) -> bool {
        let Some(expected) = self.token.as_deref() else { return false };
        presented_token(headers).is_some_and(|given| bool::from(given.as_bytes().ct_eq(expected.as_bytes())))
    }
}

/// Имена, по которым браузер может обратиться к этому серверу: имена машины и её адреса.
/// Нужны, чтобы своя же страница, открытая по сетевому адресу, считалась своим источником.
static OWN_NAMES: OnceLock<(u16, Vec<String>)> = OnceLock::new();

/// Запомнить порт службы и имена машины — вызывается один раз при старте, до сборки роутера.
pub(crate) fn remember_own_names(port: u16) {
    let _ = OWN_NAMES.set((port, own_names()));
}

fn own_names() -> Vec<String> {
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string(), "[::1]".to_string()];
    if let Ok(host) = std::env::var("HOSTNAME") {
        if !host.trim().is_empty() {
            names.push(host.trim().to_string());
        }
    }
    if let Ok(host) = std::fs::read_to_string("/etc/hostname") {
        if !host.trim().is_empty() {
            names.push(host.trim().to_string());
        }
    }
    // Адреса этой машины в сети: браузер приходит именно на них.
    if let Ok(output) = std::process::Command::new("hostname").arg("-I").output() {
        for address in String::from_utf8_lossy(&output.stdout).split_whitespace() {
            names.push(address.to_string());
        }
    }
    names.sort();
    names.dedup();
    names
}

/// Источник совпадает с одним из адресов, по которым отвечает этот сервер.
fn serves_own_page(origin: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let Some((port, names)) = OWN_NAMES.get() else { return false };
    let host = rest.split('/').next().unwrap_or_default();
    let name = host.split(':').next().unwrap_or_default();
    let given_port = host.rsplit_once(':').map(|(_, value)| value).unwrap_or_default();
    if !given_port.is_empty() && given_port != port.to_string() {
        return false;
    }
    names.iter().any(|own| own.eq_ignore_ascii_case(name))
}

fn env_or_none(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(value)) => {
            Err(t!("service-bad-value", value = format!("{name}={value:?}")))
        }
    }
}

/// Список источников через запятую (`https://studio.example:8797,http://10.0.0.5:8797`); пусто — никого.
fn parse_origins(value: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if !part.contains("://") {
            return Err(t!("service-bad-origin", value = format!("{}={part}", crate::app::service::ORIGINS_ENV)));
        }
        let part = part.trim_end_matches('/').to_string();
        if !out.contains(&part) {
            out.push(part);
        }
    }
    Ok(out)
}

static ACCESS: OnceLock<Access> = OnceLock::new();

/// Режим доступа процесса. Ставится при старте сервиса (`install`); до этого — из окружения, чтобы
/// тесты и встраивание в оболочку видели то же, что видел бы отдельный процесс.
pub(crate) fn access() -> &'static Access {
    ACCESS.get_or_init(|| match Access::from_env() {
        Ok(access) => access,
        Err(e) => {
            tracing::error!("[ERROR] {e}");
            Access::local()
        }
    })
}

pub(crate) fn install(access: Access) {
    // Уже вычисленный режим не перетирается: иначе поздний вызов тихо сменил бы политику доступа.
    if ACCESS.get().is_none() {
        let _ = ACCESS.set(access);
    }
}

fn origin_of(headers: &HeaderMap) -> Option<String> {
    headers.get(header::ORIGIN).and_then(|value| value.to_str().ok()).map(str::to_string)
}

/// Only the studio's own page and local agents may drive it: a web page in
/// the user's browser, or one rebinding a domain to this computer, sends its
/// own origin and is refused.
pub(crate) fn local_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else { return true };
    local_origin_value(origin)
}

fn local_origin_value(origin: &HeaderValue) -> bool {
    origin.to_str().is_ok_and(local_origin_value_str)
}

fn local_origin_value_str(origin: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    let host = rest.split('/').next().unwrap_or_default();
    let host = if host.starts_with('[') { host.split(']').next().map(|name| format!("{name}]")).unwrap_or_default() } else { host.split(':').next().unwrap_or_default().to_string() };
    scheme == "tauri" || LOCAL_HOSTS.contains(&host.as_str())
}

pub(crate) fn foreign_origin() -> Response {
    (StatusCode::FORBIDDEN, "This studio answers only its own window and agents on this computer.").into_response()
}

/// DNS-rebinding: страница чужого домена, перепривязанного на 127.0.0.1, шлёт свой Host. Порт в Host браузер
/// берёт из того же URL, по которому подключился, поэтому решает имя хоста.
fn local_host(request: &Request) -> bool {
    let host = request
        .headers()
        .get(header::HOST)
        .map(|host| host.to_str().ok())
        .unwrap_or_else(|| request.uri().authority().map(|authority| authority.as_str()));
    let Some(host) = host else { return false };
    let host = host.rsplit('@').next().unwrap_or_default();
    let name = if host.starts_with('[') {
        host.split(']').next().map(|name| format!("{name}]")).unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default().to_string()
    };
    if LOCAL_HOSTS.iter().any(|local| local.eq_ignore_ascii_case(&name)) {
        return true;
    }
    // В сетевом режиме браузер обращается к машине по её сетевому адресу или имени: такие
    // запросы тоже законны, если адрес принадлежит этой машине и порт — порт службы.
    serves_own_name(&name)
}

/// Имя совпадает с одним из адресов, по которым отвечает эта машина.
fn serves_own_name(name: &str) -> bool {
    let Some((_, names)) = OWN_NAMES.get() else { return false };
    names.iter().any(|own| own.eq_ignore_ascii_case(name))
}

/// Запрос, который браузер кросс-доменно может прислать только после CORS-preflight (его студия отклоняет для
/// чужого источника): тело application/json. Локальный агент со своим Origin проходит через него.
fn is_json_request(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("application/json"))
}

/// Запрос пришёл через петлю от страницы или агента этой машины: соединение с петли, Host — локальное имя,
/// Origin нет или он локальный. Таким запросам токен не нужен и в сетевом режиме, иначе окно студии на этой
/// же машине перестало бы работать. Соединение важнее Host: удалённый клиент может подделать Host, но не
/// адрес, с которого пришёл. Без сведений о соединении (тесты, встраивание в процесс) решает Host.
fn loopback_request(request: &Request) -> bool {
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0.ip());
    let from_loopback = peer.map_or(true, |ip| ip.is_loopback());
    from_loopback
        && local_host(request)
        && origin_of(request.headers()).as_deref().map_or(true, local_origin_value_str)
}

/// Токен из запроса: `Authorization: Bearer <токен>`, `X-Speech-Token: <токен>` или cookie `speech_token`.
fn presented_token(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(token) = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")) {
            let token = unescape(token.trim());
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    if let Some(value) = headers.get("x-speech-token").and_then(|v| v.to_str().ok()) {
        let token = unescape(value.trim());
        if !token.is_empty() {
            return Some(token);
        }
    }
    for cookie in headers.get_all(header::COOKIE) {
        let Ok(cookie) = cookie.to_str() else { continue };
        for pair in cookie.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else { continue };
            if name == TOKEN_COOKIE && !value.is_empty() {
                return Some(unescape(value));
            }
        }
    }
    None
}

/// Токен в заголовке может прийти в процентах: HTTP-клиенты требуют ASCII, а токен бывает
/// на кириллице. В адресе входа браузер кодирует так же, поэтому раскодируем всегда.
fn unescape(value: &str) -> String {
    percent_encoding::percent_decode_str(value).decode_utf8_lossy().into_owned()
}

/// Страница пришла с того же адреса, что и запрос: браузер открыл `http://<сервер>:<порт>/`, и его Origin
/// совпадает со схемой и Host. Такой странице студия отвечает и без перечисления в разрешённых источниках —
/// адрес сервера не всегда известен заранее. Только когда Host — числовой адрес: имя хоста может быть
/// перепривязано чужим доменом (DNS-rebinding), а IP-адрес — нет. Сервер под своим именем вносится в
/// `SPEECH_STUDIO_ALLOWED_ORIGINS`.
fn same_page_as_host(request: &Request, origin: &str) -> bool {
    let Some(host) = request.headers().get(header::HOST).and_then(|value| value.to_str().ok()) else { return false };
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    let origin_host = rest.split('/').next().unwrap_or_default();
    let default = if scheme.eq_ignore_ascii_case("https") { "443" } else { "80" };
    let (origin_name, origin_port) = split_host_port(origin_host, default).unwrap_or((origin_host.to_string(), default.to_string()));
    let (host_name, host_port) = split_host_port(host, default).unwrap_or((host.to_string(), default.to_string()));
    if host_name.parse::<std::net::IpAddr>().is_err() {
        return false;
    }
    origin_name.eq_ignore_ascii_case(&host_name) && origin_port == host_port
}

/// Имя хоста и порт; порта нет — стандартный для схемы.
fn split_host_port(value: &str, default: &str) -> Option<(String, String)> {
    if let Some(inner) = value.strip_prefix('[') {
        let (name, tail) = inner.split_once(']')?;
        return Some((name.to_string(), tail.strip_prefix(':').unwrap_or(default).to_string()));
    }
    match value.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() => Some((name.to_string(), port.to_string())),
        Some((name, _)) => Some((name.to_string(), default.to_string())),
        None => Some((value.to_string(), default.to_string())),
    }
}

/// Отказ удалённому запросу в сетевом режиме; локальный режим этот путь не использует.
fn network_refusal(access: &Access, request: &Request) -> Option<Response> {
    let origin = origin_of(request.headers());
    if origin.as_deref().is_some_and(|origin| !access.origin_allowed(origin) && !same_page_as_host(request, origin)) {
        return Some(
            (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "origin_refused",
                    "detail": t!("auth-origin-refused", origin = origin.clone().unwrap_or_default(), env = crate::app::service::ORIGINS_ENV),
                })),
            )
                .into_response(),
        );
    }
    // Preflight браузер шлёт без заголовков и без cookie: разрешённому источнику он проходит до проверки токена.
    if request.method() == Method::OPTIONS {
        return None;
    }
    if access.token_matches(request.headers()) || loopback_request(request) {
        return None;
    }
    Some(
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "error": "unauthorised",
                "detail": t!("auth-token-required", header = "Authorization: Bearer <token>", cookie = TOKEN_COOKIE),
            })),
        )
            .into_response(),
    )
}

pub(crate) async fn origin_guard(State(access): State<Access>, request: Request, next: Next) -> Response {
    if access.network {
        if let Some(refusal) = network_refusal(&access, &request) {
            let shown = |name: header::HeaderName| {
                request.headers().get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()).unwrap_or_default()
            };
            tracing::warn!(
                "rejected request {} {}: Origin={:?} Host={:?}",
                request.method(),
                request.uri().path(),
                shown(header::ORIGIN),
                shown(header::HOST)
            );
            return refusal;
        }
        return next.run(request).await;
    }
    // DNS-rebinding защищает Host: страница, перепривязавшая свой домен на 127.0.0.1, всё равно шлёт свой Host.
    // Origin: кросс-доменный application/json POST браузер без CORS-preflight не отправит, а preflight чужого
    // источника CORS отклоняет; поэтому локальный агент (Claude Code, DeepSeek, другая студия), который ставит
    // свой не-локальный Origin, доходит до студии, а «простой» кросс-доменный POST, который мог бы подделать
    // браузер, не проходит.
    let allowed = local_host(&request) && (local_origin(request.headers()) || is_json_request(request.headers()));
    if !allowed {
        let shown = |name: header::HeaderName| {
            request.headers().get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()).unwrap_or_default()
        };
        tracing::warn!(
            "rejected request {} {}: Origin={:?} Host={:?}",
            request.method(),
            request.uri().path(),
            shown(header::ORIGIN),
            shown(header::HOST)
        );
        return foreign_origin();
    }
    next.run(request).await
}

/// CORS отвечает локальным источникам (dev-фронт Vite на localhost:<порт>, окно студии) и разрешённым
/// адресам из `SPEECH_STUDIO_ALLOWED_ORIGINS`. Cookie с токеном браузер прикладывает только с
/// `Access-Control-Allow-Credentials`, поэтому заголовки не перечислены звёздочкой (это с ней несовместимо),
/// а отражаются из preflight.
pub(crate) fn cors(access: &Access) -> CorsLayer {
    let allowed = access.origins.clone();
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, _| {
            local_origin_value(origin) || origin.to_str().is_ok_and(|origin| allowed.iter().any(|a| a == origin.trim_end_matches('/')))
        }))
        .allow_methods(AllowMethods::mirror_request())
        .allow_headers(AllowHeaders::mirror_request())
        .allow_credentials(true)
        .expose_headers([header::HeaderName::from_static(crate::app::tools::REV_HEADER)])
}

#[derive(Deserialize)]
pub(crate) struct Login {
    token: Option<String>,
}

/// GET /login?token=… — принимает общий токен из ссылки, ставит cookie и уводит на главную страницу.
/// Неверный токен — 401 с понятным текстом. Ручка стоит вне сторожа: она и есть вход в него.
pub(crate) async fn login(Query(query): Query<Login>) -> Response {
    let Some(expected) = access().token.as_deref() else {
        // Токен не настроен (локальный режим): входить некуда, страница открывается как обычно.
        return Redirect::to("/").into_response();
    };
    let given = query.token.as_deref().unwrap_or_default().trim();
    if given.is_empty() || !bool::from(given.as_bytes().ct_eq(expected.as_bytes())) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "bad_token", "detail": t!("login-bad-token") })),
        )
            .into_response();
    }
    // HttpOnly: странице токен не виден; SameSite=Strict: чужая вкладка его не пришлёт; Path=/: весь API.
    let cookie = format!(
        "{TOKEN_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=31536000",
        percent_encoding::utf8_percent_encode(expected, percent_encoding::NON_ALPHANUMERIC)
    );
    let mut response = Redirect::to("/").into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    #[test]
    fn only_local_pages_and_agents_may_drive_the_studio() {
        let from = |origin: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, origin.parse().unwrap());
            local_origin(&headers)
        };
        assert!(local_origin(&HeaderMap::new()), "an agent sends no origin");
        assert!(from("http://127.0.0.1:3791") && from("http://localhost") && from("http://tauri.localhost") && from("tauri://localhost") && from("http://[::1]:8791"));
        assert!(!from("https://example.com") && !from("http://127.0.0.1.evil.com") && !from("null"));
    }

    #[test]
    fn only_a_local_host_name_is_served() {
        let host = |value: Option<&str>| {
            let mut builder = Request::builder().uri("/engine/capabilities");
            if let Some(value) = value {
                builder = builder.header(header::HOST, value);
            }
            local_host(&builder.body(Body::empty()).unwrap())
        };
        assert!(host(Some("127.0.0.1:8797")) && host(Some("localhost:5173")) && host(Some("[::1]:8797")));
        assert!(host(Some("tauri.localhost")) && host(Some("LOCALHOST:8797")) && host(Some("127.0.0.1")));
        assert!(!host(Some("evil.example:8797")) && !host(Some("127.0.0.1.evil.com:8797")) && !host(Some("[::2]:8797")));
        assert!(!host(None), "a request without any host is refused");
        let absolute = Request::builder().uri("http://localhost:8797/x").body(Body::empty()).unwrap();
        assert!(local_host(&absolute), "HTTP/2 carries the host in the authority");
    }

    fn guarded(access: Access) -> Router {
        Router::new()
            .route("/probe", get(|| async { "ok" }).post(|| async { "posted" }))
            .layer(cors(&access))
            .layer(axum::middleware::from_fn_with_state(access, origin_guard))
    }

    async fn status(router: Router, request: Request) -> (StatusCode, Option<HeaderValue>) {
        let response = router.oneshot(request).await.unwrap();
        (response.status(), response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).cloned())
    }

    fn local_access() -> Access {
        Access::new(IpAddr::from([127, 0, 0, 1]), None, "").unwrap()
    }

    fn network_access() -> Access {
        Access::new(IpAddr::from([0, 0, 0, 0]), Some("secret-token"), "https://studio.example:8797").unwrap()
    }

    #[tokio::test]
    async fn the_guard_refuses_foreign_pages_before_any_handler() {
        let request = |origin: Option<&str>, host: &str| {
            let mut builder = Request::builder().method("POST").uri("/probe").header(header::HOST, host);
            if let Some(origin) = origin {
                builder = builder.header(header::ORIGIN, origin);
            }
            builder.body(Body::empty()).unwrap()
        };
        assert_eq!(status(guarded(local_access()), request(Some("https://evil.example"), "127.0.0.1:8797")).await.0, StatusCode::FORBIDDEN);
        assert_eq!(status(guarded(local_access()), request(None, "evil.example:8797")).await.0, StatusCode::FORBIDDEN);
        assert_eq!(status(guarded(local_access()), request(Some("http://evil.example:8797"), "evil.example:8797")).await.0, StatusCode::FORBIDDEN);
        assert_eq!(status(guarded(local_access()), request(None, "127.0.0.1:8797")).await.0, StatusCode::OK);

        let (code, allowed) = status(guarded(local_access()), request(Some("http://localhost:5173"), "127.0.0.1:8797")).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(allowed.as_ref().and_then(|v| v.to_str().ok()), Some("http://localhost:5173"));
    }

    #[tokio::test]
    async fn a_local_agent_with_its_own_origin_reaches_the_studio_with_json() {
        // A local agent (Claude Code, DeepSeek, another studio) may set its own non-local Origin; a JSON body
        // reaches the studio, because a browser could not send it cross-origin without a preflight the studio
        // refuses. A simple cross-origin POST a page could forge is still refused.
        let request = |origin: &str, ctype: Option<&str>| {
            let mut builder =
                Request::builder().method("POST").uri("/probe").header(header::HOST, "127.0.0.1:8797").header(header::ORIGIN, origin);
            if let Some(ctype) = ctype {
                builder = builder.header(header::CONTENT_TYPE, ctype);
            }
            builder.body(Body::empty()).unwrap()
        };
        assert_eq!(status(guarded(local_access()), request("https://chat.deepseek.com", Some("application/json"))).await.0, StatusCode::OK);
        assert_eq!(status(guarded(local_access()), request("app://client", Some("application/json; charset=utf-8"))).await.0, StatusCode::OK);
        assert_eq!(status(guarded(local_access()), request("https://evil.example", Some("text/plain"))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(status(guarded(local_access()), request("https://evil.example", None)).await.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn only_local_pages_get_a_cors_preflight() {
        let preflight = |origin: &str| {
            Request::builder()
                .method("OPTIONS")
                .uri("/probe")
                .header(header::HOST, "127.0.0.1:8797")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "DELETE")
                .body(Body::empty())
                .unwrap()
        };
        let (code, allowed) = status(guarded(local_access()), preflight("http://127.0.0.1:5178")).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(allowed.as_ref().and_then(|v| v.to_str().ok()), Some("http://127.0.0.1:5178"));
        let (code, allowed) = status(guarded(local_access()), preflight("https://evil.example")).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        assert!(allowed.is_none());
    }

    #[tokio::test]
    async fn the_real_router_is_guarded_for_api_and_spa() {
        let root = std::env::temp_dir().join(format!("dub-guard-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let app = crate::build_router(crate::AppState::new(&root));
        for path in ["/engine/capabilities", "/", "/index.html"] {
            let foreign = Request::builder()
                .uri(path)
                .header(header::HOST, "127.0.0.1:8797")
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::empty())
                .unwrap();
            assert_eq!(app.clone().oneshot(foreign).await.unwrap().status(), StatusCode::FORBIDDEN, "{path}");
            let rebound = Request::builder().uri(path).header(header::HOST, "evil.example:8797").body(Body::empty()).unwrap();
            assert_eq!(app.clone().oneshot(rebound).await.unwrap().status(), StatusCode::FORBIDDEN, "{path}");
        }
        let agent = Request::builder().uri("/engine/capabilities").header(header::HOST, "127.0.0.1:8797").body(Body::empty()).unwrap();
        assert_eq!(app.oneshot(agent).await.unwrap().status(), StatusCode::OK);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn network_mode_needs_a_token_and_reads_its_origins() {
        let network_only = Access::new(IpAddr::from([0, 0, 0, 0]), None, "");
        let message = network_only.expect_err("сеть без токена открыла бы API всем");
        assert!(message.contains("SPEECH_STUDIO_TOKEN"), "{message}");
        assert!(Access::new(IpAddr::from([0, 0, 0, 0]), Some("   "), "").is_err(), "пустой токен — тот же случай");
        assert!(Access::new(IpAddr::from([127, 0, 0, 1]), None, "").unwrap().network() == false);

        let access = Access::new(IpAddr::from([0, 0, 0, 0]), Some(" tk "), "https://a.example:8797/, http://b.example ").unwrap();
        assert!(access.network());
        assert_eq!(access.token(), Some("tk"), "пробелы вокруг токена не часть токена");
        assert_eq!(access.origins(), ["https://a.example:8797", "http://b.example"]);

        let bad = Access::new(IpAddr::from([0, 0, 0, 0]), Some("tk"), "studio.example").expect_err("источник без схемы");
        assert!(bad.contains("SPEECH_STUDIO_ALLOWED_ORIGINS"), "{bad}");
    }

    fn remote_request(origin: Option<&str>, token: Option<(&str, &str)>, cookie: Option<&str>) -> Request {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/probe")
            .header(header::HOST, "192.0.2.10:8797")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        if let Some((name, value)) = token {
            builder = builder.header(name, value);
        }
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        let mut request = builder.body(Body::empty()).unwrap();
        // Запрос издалека: соединение не с петли, даже если Host подделан под локальный.
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([192, 168, 13, 5], 51000))));
        request
    }

    #[tokio::test]
    async fn a_remote_client_cannot_pass_by_forging_a_local_host() {
        // Host подделан под локальный, но соединение чужое: без токена — 401.
        let request = Request::builder()
            .method("GET")
            .uri("/probe")
            .header(header::HOST, "127.0.0.1:8797")
            .body(Body::empty())
            .unwrap();
        let mut request = request;
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([192, 168, 13, 5], 51000))));
        assert_eq!(status(guarded(network_access()), request).await.0, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn a_page_served_from_the_same_numeric_address_is_not_foreign() {
        let page = |origin: &str, host: &str| {
            let request = Request::builder()
                .uri("/health")
                .header(header::HOST, host)
                .header(header::ORIGIN, origin)
                .body(Body::empty())
                .unwrap();
            same_page_as_host(&request, origin)
        };
        assert!(page("http://192.0.2.10:8797", "192.0.2.10:8797"), "страница со своего адреса");
        assert!(page("http://10.0.0.5:8797", "10.0.0.5:8797"));
        assert!(!page("http://192.0.2.10:8796", "192.0.2.10:8797"), "другой порт — другой источник");
        assert!(page("https://192.0.2.10:8797", "192.0.2.10:8797"), "схема здесь не важна, адрес и порт те же");
        assert!(!page("http://evil.example:8797", "192.0.2.10:8797"), "чужой источник");
        // Перепривязанный домен: Host — имя, а не IP, своей страницей не считается.
        assert!(!page("http://evil.example:8797", "evil.example:8797"), "DNS-rebinding");
        assert!(!page("http://a.example", "a.example"), "имена не проходят без списка источников");
    }

    #[tokio::test]
    async fn a_remote_call_passes_only_with_the_token_and_an_allowed_origin() {
        let access = || guarded(network_access());
        assert_eq!(status(access(), remote_request(None, None, None)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            status(access(), remote_request(None, Some((header::AUTHORIZATION.as_str(), "Bearer secret-token")), None)).await.0,
            StatusCode::OK
        );
        assert_eq!(status(access(), remote_request(None, Some(("x-speech-token", "secret-token")), None)).await.0, StatusCode::OK);
        assert_eq!(status(access(), remote_request(None, None, Some("other=1; speech_token=secret-token"))).await.0, StatusCode::OK);
        assert_eq!(status(access(), remote_request(None, Some((header::AUTHORIZATION.as_str(), "Bearer wrong")), None)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(status(access(), remote_request(None, None, Some("speech_token=wrong"))).await.0, StatusCode::UNAUTHORIZED);

        // Разрешённый источник браузера: с токеном — пропуск, без — 401, из чужого — 403.
        assert_eq!(
            status(access(), remote_request(Some("https://studio.example:8797"), Some((header::AUTHORIZATION.as_str(), "Bearer secret-token")), None)).await.0,
            StatusCode::OK
        );
        assert_eq!(status(access(), remote_request(Some("https://studio.example:8797"), None, None)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            status(access(), remote_request(Some("https://evil.example"), Some((header::AUTHORIZATION.as_str(), "Bearer secret-token")), None)).await.0,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn a_preflight_and_the_local_window_need_no_token() {
        let preflight = Request::builder()
            .method("OPTIONS")
            .uri("/probe")
            .header(header::HOST, "192.0.2.10:8797")
            .header(header::ORIGIN, "https://studio.example:8797")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .body(Body::empty())
            .unwrap();
        let (code, allowed) = status(guarded(network_access()), preflight).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(allowed.as_ref().and_then(|v| v.to_str().ok()), Some("https://studio.example:8797"));

        // Окно студии на этой же машине: петля, свой Origin, без токена — как и раньше.
        let window = Request::builder()
            .method("POST")
            .uri("/probe")
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::ORIGIN, "tauri://localhost")
            .body(Body::empty())
            .unwrap();
        assert_eq!(status(guarded(network_access()), window).await.0, StatusCode::OK);
        let agent = Request::builder().uri("/probe").header(header::HOST, "127.0.0.1:8797").body(Body::empty()).unwrap();
        assert_eq!(status(guarded(network_access()), agent).await.0, StatusCode::OK);
    }

    #[test]
    fn the_token_is_read_from_any_of_the_three_places() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer tk-1".parse().unwrap());
        assert_eq!(presented_token(&headers).as_deref(), Some("tk-1"));
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-token", "tk-2".parse().unwrap());
        assert_eq!(presented_token(&headers).as_deref(), Some("tk-2"));
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "speech_token=tk%2D3; a=b".parse().unwrap());
        assert_eq!(presented_token(&headers).as_deref(), Some("tk-3"), "cookie приходит процентно закодированной");
        assert_eq!(presented_token(&HeaderMap::new()), None);
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert_eq!(presented_token(&headers), None);
    }
}
