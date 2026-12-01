//! Точка входа speech-server: поднимает axum на адресе `SPEECH_STUDIO_BIND` (по умолчанию 127.0.0.1) и порту
//! `SPEECH_STUDIO_PORT` (по умолчанию 8797). Адрес вне петли включает сетевой режим, а он без
//! `SPEECH_STUDIO_TOKEN` не стартует: API не должен открыться всем, кто видит порт.
//! Корень репо резолвится из env SPEECH_STUDIO_ROOT, иначе — рабочий каталог процесса.

use speech_server::service::{self, Claim};
use speech_server::{augment_path_for_tools, init_proxy_route, serve, AppState};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Рецепт «taskkill //IM speech-server.exe //F» не должен оставлять сирот (llama-server, ffmpeg, roformer).
    let bound = speech_server::process_group::bind_children_to_this_process();

    speech_server::diagnostics::init_logging();
    if !bound {
        tracing::error!("the process did not join its job object: sidecars are stopped only by their own destructors");
    }

    let repo_root = speech_server::service::settings().data_dir(&std::env::current_dir().expect("cwd"));
    speech_server::diagnostics::log_to_file(&repo_root);

    // Испорченный файл настроек останавливает запуск: молча работать с догадками опаснее,
    // чем сказать, что файл неверный.
    if let Some(error) = speech_server::service::settings_error() {
        anyhow::bail!("{error}");
    }
    speech_server::ensure_library_path(&repo_root);

    // Режим доступа читается до открытия порта: в сетевом режиме без токена дальше идти некуда.
    let access = speech_server::Access::from_env().map_err(anyhow::Error::msg)?;
    speech_server::service::install_access(access.clone());
    let bind = access.bind();
    let port = service::listen_port().map_err(anyhow::Error::msg)?;
    let listener = match tokio::task::spawn_blocking(move || service::claim_addr(bind, port, Duration::from_secs(20))).await? {
        Ok(Claim::Bound(l)) => l,
        Ok(Claim::AlreadyRunning(r)) => anyhow::bail!(
            "Speech Studio {} is already running on 127.0.0.1:{port} ({}, repo_root={}); not starting a second service",
            r.version,
            r.service_executable,
            r.repo_root
        ),
        Err(busy) => return Err(busy.into()),
    };

    // Прописать в PATH каталоги скачанных бинарей (ffmpeg/llama/higgs-engine) до старта — чтобы после
    // автозакачки они находились без рестарта процесса.
    speech_server::apply_gpu_choice(&repo_root);
    augment_path_for_tools(&repo_root);
    init_proxy_route(&repo_root);
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    speech_server::set_ort_dylib_env(&repo_root, &exe_dir).map_err(anyhow::Error::msg)?;

    let state = AppState::new(&repo_root);
    tracing::info!(
        "speech-server {}: repo_root={}, workspace={}, web_root={:?}",
        service::app_version(),
        state.repo_root.display(),
        state.workspace.display(),
        state.web_root
    );
    if access.network() {
        tracing::info!("network mode: token required, CORS origins: {:?}", access.origins());
        // Сетевой режим: окно на сервере никто не увидит и не нажмёт, а вызов диалога при живом X-сервере
        // висит без ответа. Поэтому диалоги сразу отвечают 501, а выбор папок идёт в браузере человека.
        speech_server::mark_network_mode(true);
        tracing::info!("network mode: system dialogs answer 501; folders are picked in the browser");
    }

    tracing::info!("listening on http://{}/", listener.local_addr()?);
    serve(state, listener).await
}
