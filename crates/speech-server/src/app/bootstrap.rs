use super::{augment_path_for_tools, build_router, init_proxy_route};
use crate::app::{self, guard, hub, https, service};
use crate::listening::watching as listen_watch;
use crate::{setup, AppState};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;

/// Поднять axum-сервер БЛОКИРУЮЩЕ на собственном tokio-рантайме. Для встраивания в десктоп-оболочку ОДНИМ
/// процессом (вместо запуска speech-server.exe отдельным subprocess) — вызывать из фонового std::thread.
/// Слушатель уже занят вызывающим (service::claim_port); augment PATH под инструменты делается здесь же.
pub fn serve_blocking(repo_root: impl AsRef<Path>, listener: std::net::TcpListener) -> anyhow::Result<()> {
    let root = repo_root.as_ref().to_path_buf();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        augment_path_for_tools(&root);
        init_proxy_route(&root);
        serve(AppState::new(&root), listener).await
    })
}

/// Обслуживать API и SPA на занятом слушателе до остановки рантайма.
///
/// В локальном режиме — обычный HTTP, как раньше. В сетевом на том же порту принимаются и HTTP, и HTTPS:
///  - HTTPS нужен браузеру: `crypto.randomUUID()` доступна только в защищённом контексте, а интерфейс
///    её вызывает; по обычному HTTP страница отдаётся, но не отрисовывается. Сертификат самоподписанный.
///  - HTTP оставлен ради проверок и простых клиентов (`curl`, локальный агент на этой машине): первый
///    запрос по HTTP выглядит ровно как раньше — 401 без токена, 200 с ним.
/// Различить их просто: TLS-соединение начинается с байта 0x16 (ClientHello), HTTP — с буквы метода.
pub async fn serve(state: AppState, listener: std::net::TcpListener) -> anyhow::Result<()> {
    listener.set_nonblocking(true)?;
    service::record_port(listener.local_addr()?.port());
    let listener = TcpListener::from_std(listener)?;
    hub::start(&state.repo_root, &state.workspace);
    listen_watch::resume(app::listening::watch_dependencies(&state));
    // models another program already has are linked in at start; only what is missing everywhere is downloaded
    let root = state.repo_root.clone();
    tokio::task::spawn_blocking(move || {
        for (id, app) in setup::import_from_neighbors(&root, &hub::neighbors(), false) {
            tracing::info!("model {id} taken from {app}, not downloaded");
        }
    });

    let access = guard::access();
    let repo_root = state.repo_root.clone();
    let router = build_router(state);
    if !access.network() {
        axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await?;
        return Ok(());
    }

    // Сетевой режим: сертификат рядом с данными студии.
    let data_dir: PathBuf = repo_root.join("tls");
    let acceptor = https::acceptor(&data_dir, access.bind())?;
    tracing::info!("network mode serves HTTPS (certificate {}) and plain HTTP on the same port", data_dir.display());
    serve_connections(listener, router, acceptor).await
}

/// Обслуживать соединения на одном порту: TLS — если пришёл ClientHello, иначе обычный HTTP.
async fn serve_connections(listener: TcpListener, router: axum::Router, acceptor: tokio_rustls::TlsAcceptor) -> anyhow::Result<()> {
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use hyper_util::server::conn::auto::Builder;
    use tower::ServiceExt;

    // Один сборщик на все соединения: он дешёвый и потокобезопасный.
    let builder = Arc::new(Builder::new(TokioExecutor::new()));
    loop {
        let (stream, peer) = listener.accept().await?;
        let acceptor = acceptor.clone();
        let builder = builder.clone();
        let app = router.clone();
        tokio::spawn(async move {
            let mut first = [0u8; 1];
            // Заглянуть в первый байт, не забирая его: TLS — 0x16, HTTP — буква метода.
            let tls = match stream.peek(&mut first).await {
                Ok(_) => first[0] == 0x16,
                Err(_) => return,
            };
            let service = hyper_util::service::TowerToHyperService::new(
                app.into_service().map_request(move |mut request: hyper::Request<hyper::body::Incoming>| {
                    request.extensions_mut().insert(axum::extract::ConnectInfo(peer));
                    request
                }),
            );
            let served = if tls {
                match acceptor.accept(stream).await {
                    Ok(tls) => builder.serve_connection_with_upgrades(TokioIo::new(tls), service).await.map_err(|e| e.to_string()),
                    Err(e) => {
                        tracing::warn!("TLS: рукопожатие с {peer} не удалось: {e}");
                        return;
                    }
                }
            } else {
                builder.serve_connection_with_upgrades(TokioIo::new(stream), service).await.map_err(|e| e.to_string())
            };
            if let Err(error) = served {
                tracing::debug!("соединение {peer} закрыто: {error}");
            }
        });
    }
}
