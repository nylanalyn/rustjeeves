//! A raw TCP relay destination with TLS authenticated against the IRC server.
use super::*;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Abort the bridge on reconnect, shutdown, cancellation, or registration failure.
pub(super) struct Bridge(JoinHandle<()>);

impl Drop for Bridge {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) async fn connect(
    cfg: &ServerConfig,
    config: &mut Config,
    log: LogBus,
) -> Result<Bridge> {
    anyhow::ensure!(
        !cfg.proxy_host.trim().is_empty() && cfg.proxy_port != 0,
        "TCP proxy requires a host and nonzero port"
    );
    let upstream = timeout(CONNECT_TIMEOUT, async {
        TcpStream::connect((cfg.proxy_host.as_str(), cfg.proxy_port)).await
    })
    .await
    .context("TCP proxy connection timed out")?
    .context("connecting to TCP proxy")?;
    upstream.set_nodelay(true)?;

    if cfg.tls {
        let mut builder = native_tls::TlsConnector::builder();
        builder.danger_accept_invalid_certs(cfg.accept_invalid_certs);
        let connector = tokio_native_tls::TlsConnector::from(builder.build()?);
        let stream = timeout(CONNECT_TIMEOUT, connector.connect(&cfg.host, upstream))
            .await
            .context("IRC TLS handshake through TCP proxy timed out")?
            .context("IRC TLS handshake through TCP proxy")?;
        bridge(stream, config, log, cfg.label.clone()).await
    } else {
        bridge(upstream, config, log, cfg.label.clone()).await
    }
}

async fn bridge<S>(
    mut upstream: S,
    config: &mut Config,
    log: LogBus,
    label: String,
) -> Result<Bridge>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    config.server = Some("127.0.0.1".into());
    config.port = Some(listener.local_addr()?.port());
    // TLS, when enabled, has already been established above with the real hostname.
    config.use_tls = Some(false);
    Ok(Bridge(tokio::spawn(async move {
        let result: Result<()> = async {
            let (mut local, _) = timeout(CONNECT_TIMEOUT, listener.accept()).await??;
            drop(listener); // One client, one upstream, no listener left behind.
            local.set_nodelay(true)?;
            tokio::io::copy_bidirectional(&mut local, &mut upstream).await?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            log.error("irc", format!("[{label}] TCP proxy bridge: {error:#}"));
        }
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn tcp_proxy_forwards_both_directions_and_closes_on_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cfg = ServerConfig::placeholder();
        // This hostname must never be resolved for a raw, non-TLS proxy connection.
        cfg.host = "unresolvable.invalid".into();
        cfg.tls = false;
        cfg.proxy_enabled = true;
        cfg.proxy_host = "127.0.0.1".into();
        cfg.proxy_port = listener.local_addr().unwrap().port();
        let mut config = build_config(&cfg);
        let bridge = connect(&cfg, &mut config, super::super::tests::dummy_log())
            .await
            .unwrap();
        let (mut remote, _) = listener.accept().await.unwrap();
        let mut local = TcpStream::connect((config.server().unwrap(), config.port()))
            .await
            .unwrap();
        local.write_all(b"PING :out\r\n").await.unwrap();
        let mut buffer = [0; 11];
        timeout(CONNECT_TIMEOUT, remote.read_exact(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer, b"PING :out\r\n");
        remote.write_all(b"PONG :in!\r\n").await.unwrap();
        timeout(CONNECT_TIMEOUT, local.read_exact(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer, b"PONG :in!\r\n");
        drop(bridge);
        assert_eq!(
            timeout(CONNECT_TIMEOUT, remote.read(&mut buffer))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn tcp_proxy_tls_failure_does_not_downgrade_or_fall_back() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cfg = ServerConfig::placeholder();
        cfg.host = "unresolvable.invalid".into();
        cfg.proxy_enabled = true;
        cfg.proxy_host = "127.0.0.1".into();
        cfg.proxy_port = listener.local_addr().unwrap().port();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut hello = [0; 4096];
            let len = timeout(CONNECT_TIMEOUT, stream.read(&mut hello))
                .await
                .unwrap()
                .unwrap();
            assert!(hello[..len]
                .windows(b"unresolvable.invalid".len())
                .any(|window| window == b"unresolvable.invalid"));
            stream.write_all(b"not TLS\r\n").await.unwrap();
        });
        let mut config = build_config(&cfg);
        assert!(connect(&cfg, &mut config, super::super::tests::dummy_log())
            .await
            .is_err());
        assert_eq!(config.server().unwrap(), "unresolvable.invalid");
        assert!(config.use_tls());
        peer.await.unwrap();
    }
}
