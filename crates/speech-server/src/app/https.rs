//! HTTPS для сетевого режима.
//!
//! Браузер даёт `crypto.randomUUID()` только в защищённом контексте, а интерфейс студии
//! её вызывает: по обычному HTTP страница отдаётся, но не отрисовывается. Поэтому при
//! сетевом режиме сервер сам делает самоподписанный сертификат на имена этой машины и
//! говорит по TLS. Сертификат хранится в каталоге данных, чтобы адрес не менялся между
//! запусками и браузер не спрашивал подтверждение каждый раз.

use std::io::BufReader;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

const CERT_FILE: &str = "server-cert.pem";
const KEY_FILE: &str = "server-key.pem";

/// Имена, которые попадут в сертификат: адреса этой машины и её имя.
fn subject_names(bind: IpAddr) -> Vec<String> {
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    if !bind.is_unspecified() {
        names.push(bind.to_string());
    }
    if let Ok(output) = std::process::Command::new("hostname").arg("-I").output() {
        for address in String::from_utf8_lossy(&output.stdout).split_whitespace() {
            names.push(address.to_string());
        }
    }
    if let Ok(host) = std::env::var("HOSTNAME") {
        if !host.trim().is_empty() {
            names.push(host.trim().to_string());
        }
    }
    names.sort();
    names.dedup();
    names
}

/// Прочитать сертификат и ключ, если они уже есть и читаются.
fn load_existing(dir: &Path) -> Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);
    let cert_pem = std::fs::read(&cert_path).ok()?;
    let key_pem = std::fs::read(&key_path).ok()?;

    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut BufReader::new(cert_pem.as_slice()))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if certs.is_empty() {
        return None;
    }
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut BufReader::new(key_pem.as_slice())).ok()??;
    Some((certs, key))
}

/// Сделать сертификат на имена машины и сохранить его рядом с данными студии.
fn generate(dir: &Path, bind: IpAddr) -> anyhow::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let names = subject_names(bind);
    let mut params = rcgen::CertificateParams::new(names.clone()).context("сертификат: список имён не принят")?;
    params.distinguished_name.push(rcgen::DnType::CommonName, "Speech Studio");
    let key_pair = rcgen::KeyPair::generate().context("сертификат: не удалось создать ключ")?;
    let cert = params.self_signed(&key_pair).context("сертификат: не удалось подписать")?;

    std::fs::create_dir_all(dir).ok();
    std::fs::write(dir.join(CERT_FILE), cert.pem()).context("сертификат: не записался файл сертификата")?;
    // ключ только владельцу: посторонним он не нужен
    let key_path = dir.join(KEY_FILE);
    std::fs::write(&key_path, key_pair.serialize_pem()).context("сертификат: не записался файл ключа")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
    }

    tracing::info!("HTTPS: сертификат для {names:?} создан в {}", dir.display());
    let der = CertificateDer::from(cert.der().to_vec());
    let key = PrivateKeyDer::try_from(key_pair.serialize_der()).map_err(|e| anyhow::anyhow!("ключ: {e}"))?;
    Ok((vec![der], key))
}

/// Собрать TLS-приёмник: сертификат берётся готовый или создаётся заново.
pub fn acceptor(data_dir: &PathBuf, bind: IpAddr) -> anyhow::Result<TlsAcceptor> {
    // rustls с несколькими провайдерами в дереве не выбирает один сам: назначаем явно.
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let pair = load_existing(data_dir).unwrap_or(generate(data_dir, bind)?);
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(pair.0, pair.1)
        .context("TLS: сертификат и ключ не подошли друг другу")?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}
