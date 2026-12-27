//! TLS around SSH. sing-box speaks SSH but cannot put TLS around it, so
//! beacond does that part: sing-box connects to a port here, and what it
//! says goes on inside TLS. The way out is a port of sing-box again, which
//! finds the server and connects to it like it does for the other kinds.

use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature};
use tokio_rustls::rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    self, CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme,
};
use tokio_rustls::TlsConnector;
use webpki::EndEntityCert;

const HANDSHAKE_WITHIN: Duration = Duration::from_secs(10);

/// Said when the server has another key than it should. sing-box's own words
/// for it, so that one explanation does for both.
const OTHER_KEY: &str = "unrecognized remote public key";

/// Knows the server by the SHA-256 of its public key. Without one any
/// certificate will do: SSH inside checks the server's host key, always, so
/// nobody in between can read along or stand in for it.
#[derive(Debug)]
struct ByKey {
    pin: Option<String>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for ByKey {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(pin) = &self.pin {
            let key = EndEntityCert::try_from(certificate)
                .map_err(|_| CertificateError::BadEncoding)?
                .subject_public_key_info();
            if BASE64_STANDARD.encode(Sha256::digest(&key)) != *pin {
                return Err(rustls::Error::General(OTHER_KEY.into()));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    // That the server holds the certificate's key is checked as ever.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, certificate, signed, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn connector(pin: &str) -> Result<TlsConnector, String> {
    let provider: CryptoProvider = ring::default_provider();
    let algorithms = provider.signature_verification_algorithms;
    // Before 1.3 the certificate crosses the line in the open, and it is
    // not for the name that is shown. A server without a pin may be older.
    let versions = if pin.is_empty() {
        rustls::ALL_VERSIONS
    } else {
        &[&rustls::version::TLS13][..]
    };
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)
        .map_err(|e| format!("TLS cannot be used: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ByKey {
            pin: (!pin.is_empty()).then(|| pin.to_owned()),
            algorithms,
        }))
        .with_no_client_auth();
    // What a browser asks for.
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(TlsConnector::from(Arc::new(config)))
}

/// A running wrapper. It stops when this is dropped.
pub struct Wrap {
    /// The site name and the pin it was started with.
    with: (String, String),
    task: JoinHandle<()>,
    said: Arc<Mutex<String>>,
}

impl Drop for Wrap {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Wrap {
    /// Listens on `port` on loopback and passes each connection on to `to`,
    /// inside TLS that names `sni`.
    pub async fn start(port: u16, to: u16, sni: &str, pin: &str) -> Result<Wrap, String> {
        let connector = connector(pin)?;
        let name = ServerName::try_from(sni.to_owned())
            .map_err(|_| "The site name to show must look like www.example.com.")?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|e| format!("Port {port} on this machine cannot be used: {e}"))?;
        let said = Arc::new(Mutex::new(String::new()));
        let heard = said.clone();
        let task = tokio::spawn(async move {
            // Dropped with this task, and the connections with it.
            let mut open = JoinSet::new();
            loop {
                let Ok((near, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                };
                while open.try_join_next().is_some() {}
                let (connector, name, heard) = (connector.clone(), name.clone(), heard.clone());
                open.spawn(async move {
                    if let Err(why) = pass_on(near, to, connector, name).await {
                        *heard.lock().unwrap() = why;
                    }
                });
            }
        });
        Ok(Wrap {
            with: (sni.to_owned(), pin.to_owned()),
            task,
            said,
        })
    }

    /// Stops it, and returns once its port is free again.
    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    pub fn is_for(&self, sni: &str, pin: &str) -> bool {
        self.with.0 == sni && self.with.1 == pin && !self.task.is_finished()
    }

    /// What was last wrong with the server's TLS, or nothing.
    pub fn said(&self) -> String {
        self.said.lock().unwrap().clone()
    }
}

/// Carries one connection. An error is one about TLS: when the server cannot
/// be reached at all, sing-box says so itself.
async fn pass_on(
    mut near: TcpStream,
    to: u16,
    connector: TlsConnector,
    name: ServerName<'static>,
) -> Result<(), String> {
    let Ok(far) = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).await else {
        return Ok(());
    };
    let _ = (near.set_nodelay(true), far.set_nodelay(true));
    let shaken = tokio::time::timeout(HANDSHAKE_WITHIN, connector.connect(name, far)).await;
    let mut far = match shaken {
        Ok(Ok(far)) => far,
        Ok(Err(e)) if e.kind() == ErrorKind::InvalidData => {
            let text = e.to_string();
            return Err(if text.contains("InvalidContentType") {
                "does not look like a TLS handshake".to_owned()
            } else {
                text
            });
        }
        _ => return Ok(()),
    };
    let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
    Ok(())
}
