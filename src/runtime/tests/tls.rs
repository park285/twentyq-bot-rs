use iris_h3::{Client, ClientOptions, QuicSettings, Server, ServerOptions};
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

pub fn certificate(directory: &Path) {
    let key = KeyPair::generate().unwrap();
    let mut root = CertificateParams::new(Vec::<String>::new()).unwrap();
    root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    root.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let authority = root.self_signed(&key).unwrap();
    let mut leaf =
        CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]).unwrap();
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server_key = KeyPair::generate().unwrap();
    let server_cert = leaf
        .signed_by(&server_key, &Issuer::new(root, key))
        .unwrap();
    fs::write(directory.join("ca.pem"), authority.pem()).unwrap();
    fs::write(directory.join("cert.pem"), server_cert.pem()).unwrap();
    let key_path = directory.join("key.pem");
    fs::write(&key_path, server_key.serialize_pem()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

pub fn server(dir: &Path) -> Server {
    Server::bind(&ServerOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        cert_file: dir.join("cert.pem"),
        key_file: dir.join("key.pem"),
        reload_interval: iris_h3::DEFAULT_RELOAD_INTERVAL,
        header_read_timeout: Duration::from_secs(5),
        body_read_timeout: Some(Duration::from_secs(5)),
        max_connections: None,
    })
    .unwrap()
}

pub fn client(directory: &Path, address: SocketAddr) -> Client {
    let trust = iris_h3::load_trust_anchors(&directory.join("ca.pem")).unwrap();
    let options = ClientOptions {
        host: address.ip().to_string(),
        port: address.port(),
        server_name: Some("localhost".to_owned()),
        guard: None,
        handshake_timeout: Some(Duration::from_secs(3)),
    };
    Client::new(
        iris_h3::client_config(&trust, QuicSettings::STACK).unwrap(),
        options,
    )
}
