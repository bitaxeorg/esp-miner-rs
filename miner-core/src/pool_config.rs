//! A pool of the settings, from its JSON object.

use heapless::String;
use serde::Deserialize;

/// The protocols of `stratumProtocol`.
pub const PROTOCOL_V1: &str = "SV1";
pub const PROTOCOL_V2: &str = "SV2";
pub const PROTOCOL_DATUM: &str = "DATUM";
/// Stratum Local, a Bitcoin node's server on the local network.
pub const PROTOCOL_SL: &str = "SL";

/// The DATUM pool's public key when the settings have none: OCEAN's.
pub const DATUM_DEFAULT_POOL_KEY: &str = "f21f2f0ef0aa1970468f22bad9bb7f4535146f8e4a8f646bebc93da3d89b1406f40d032f09a417d94dc068055df654937922d2c89522e3e8f6f0e649de473003";
/// The RPC port of a Bitcoin node on the main chain.
pub const DATUM_DEFAULT_NODE_PORT: u16 = 8332;
/// The miner's coinbase tag when the settings have none.
pub const DATUM_DEFAULT_TAG: &str = "DATUM Bitaxe";

/// The parts of a pool entry the miner uses. Other members of the object are ignored.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PoolConfig {
    #[serde(rename = "stratumProtocol", default = "protocol_v1")]
    pub protocol: String<8>,
    #[serde(rename = "stratumURL")]
    pub url: String<128>,
    #[serde(rename = "stratumPort")]
    pub port: u16,
    #[serde(rename = "stratumUser", default)]
    pub user: String<128>,
    #[serde(rename = "stratumPassword", default)]
    pub password: String<64>,
    #[serde(rename = "stratumSuggestedDifficulty", default)]
    pub suggested_difficulty: u32,
    #[serde(rename = "stratumExtranonceSubscribe", default)]
    pub extranonce_subscribe: bool,
    #[serde(rename = "stratumTLS", default)]
    pub tls: u16,
    /// Read the outputs of the work's coinbase, to check it pays the miner.
    #[serde(rename = "stratumDecodeCoinbase", default = "yes")]
    pub decode_coinbase: bool,
    /// Warn when the coinbase pays the miner nothing, or less than 95 % of its value.
    #[serde(rename = "stratumShareWarning", default = "yes")]
    pub share_warning: bool,
    /// Stratum V2 channel: `extended` (the default) or `standard`.
    #[serde(rename = "stratumV2ChannelType", default)]
    pub sv2_channel_type: String<16>,
    /// Stratum V2 authority public key of the pool, in base58; empty takes any pool key.
    #[serde(rename = "stratumV2AuthorityPubkey", default)]
    pub sv2_authority_key: String<64>,
    /// Stratum V2: refuse to connect without an authority public key.
    #[serde(rename = "stratumV2RequireAuth", default)]
    pub sv2_require_auth: bool,
    /// DATUM: the pool's public key, 128 hex digits; empty for [`DATUM_DEFAULT_POOL_KEY`].
    #[serde(rename = "datumPoolPubkey", default)]
    pub datum_pool_key: String<128>,
    /// DATUM: the Bitcoin node the block templates come from (its RPC interface).
    #[serde(rename = "datumNodeURL", default)]
    pub datum_node_url: String<64>,
    /// 0 for [`DATUM_DEFAULT_NODE_PORT`].
    #[serde(rename = "datumNodePort", default)]
    pub datum_node_port: u16,
    #[serde(rename = "datumNodeUser", default)]
    pub datum_node_user: String<64>,
    #[serde(rename = "datumNodePassword", default)]
    pub datum_node_password: String<64>,
    /// DATUM: the miner's coinbase tag; empty for [`DATUM_DEFAULT_TAG`].
    #[serde(rename = "datumCoinbaseTag", default)]
    pub datum_coinbase_tag: String<64>,
    /// Stratum Local: the miner's text in the coinbases that have room for it.
    #[serde(rename = "graffiti", default)]
    pub graffiti: String<100>,
    /// Stratum Local: the address the coinbase pays what the template leaves to the miner.
    #[serde(rename = "payoutAddress", default)]
    pub payout_address: String<128>,
}

fn yes() -> bool {
    true
}

fn protocol_v1() -> String<8> {
    String::try_from(PROTOCOL_V1).unwrap_or_default()
}

impl PoolConfig {
    /// Reads a pool entry. `None` for an empty slot, invalid JSON or a pool without host.
    pub fn parse(json: &str) -> Option<Self> {
        if json.trim().is_empty() {
            return None;
        }
        let (pool, _) = serde_json_core::from_str::<Self>(json).ok()?;
        (!pool.host().is_empty()).then_some(pool)
    }

    /// Host name or address of the URL, without a scheme, port or path.
    pub fn host(&self) -> &str {
        host_and_port(&self.url).0
    }

    /// The pool speaks Stratum V2.
    pub fn is_sv2(&self) -> bool {
        self.protocol.eq_ignore_ascii_case(PROTOCOL_V2)
    }

    /// The pool user name to check the coinbase payout against, `None` when the coinbase is not
    /// to be decoded.
    pub fn payout_user(&self) -> Option<&str> {
        self.decode_coinbase.then_some(self.user.as_str())
    }

    /// The pool is a DATUM pool: the miner builds its own templates.
    pub fn is_datum(&self) -> bool {
        self.protocol.eq_ignore_ascii_case(PROTOCOL_DATUM)
    }

    /// The pool is a Stratum Local server.
    pub fn is_sl(&self) -> bool {
        self.protocol.eq_ignore_ascii_case(PROTOCOL_SL)
    }

    /// A Stratum V1 or Stratum Local session in the clear to a host outside the local network:
    /// anyone on the way can read and change it, and send the hashrate elsewhere. Stratum V2 and
    /// DATUM encrypt theirs; Stratum Local, made for the local network, always runs in the
    /// clear.
    pub fn is_insecure(&self) -> bool {
        !self.is_sv2()
            && !self.is_datum()
            && (self.tls == 0 || self.is_sl())
            && !crate::web::is_local_host(self.host())
    }

    /// The protocol as the dashboard names it, with the channel type of Stratum V2.
    pub fn mode(&self) -> &'static str {
        if self.is_datum() {
            PROTOCOL_DATUM
        } else if self.is_sl() {
            "Stratum Local"
        } else if !self.is_sv2() {
            PROTOCOL_V1
        } else if self.sv2_channel_type.eq_ignore_ascii_case("standard") {
            "SV2 Standard Channel"
        } else {
            "SV2 Extended Channel"
        }
    }

    /// The DATUM pool's public key.
    pub fn datum_pool_key(&self) -> &str {
        match self.datum_pool_key.trim() {
            "" => DATUM_DEFAULT_POOL_KEY,
            key => key,
        }
    }

    /// Host and port of the Bitcoin node of a DATUM pool.
    pub fn datum_node(&self) -> (&str, u16) {
        let (host, port) = host_and_port(&self.datum_node_url);
        let port = match (port, self.datum_node_port) {
            (Some(p), _) => p,
            (None, 0) => DATUM_DEFAULT_NODE_PORT,
            (None, p) => p,
        };
        (host, port)
    }

    /// The miner's coinbase tag for DATUM.
    pub fn datum_tag(&self) -> &str {
        match self.datum_coinbase_tag.as_str() {
            "" => DATUM_DEFAULT_TAG,
            tag => tag,
        }
    }

    /// Port: from the URL if it has one, else `port`.
    pub fn effective_port(&self) -> u16 {
        host_and_port(&self.url).1.unwrap_or(self.port)
    }
}

/// Splits a pool URL such as `stratum+tcp://pool.example:3333/path` or
/// `stratum-local://worker@192.168.1.10:3332` into host and port.
pub fn host_and_port(url: &str) -> (&str, Option<u16>) {
    let url = url.trim();
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    let url = url.split(['/', '?']).next().unwrap_or("");
    let url = url.rsplit_once('@').map_or(url, |(_, rest)| rest);
    match url.rsplit_once(':') {
        Some((host, port)) => match port.parse() {
            Ok(port) => (host, Some(port)),
            Err(_) => (url, None),
        },
        None => (url, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_entry_and_ignores_unknown_members() {
        let pool = PoolConfig::parse(
            r#"{"stratumProtocol":"SV1","stratumURL":"public-pool.io","stratumPort":21496,
                "stratumUser":"bc1qexample.worker","stratumPassword":"x",
                "stratumSuggestedDifficulty":1000,"stratumExtranonceSubscribe":false,
                "stratumTLS":0,"stratumCert":"","stratumV2ChannelType":"extended",
                "stratumDecodeCoinbase":true,"stratumShareWarning":false}"#,
        )
        .unwrap();
        assert_eq!(pool.host(), "public-pool.io");
        assert_eq!(pool.effective_port(), 21496);
        assert_eq!(pool.user, "bc1qexample.worker");
        assert_eq!(pool.password, "x");
        assert_eq!(pool.suggested_difficulty, 1000);
        assert_eq!(pool.protocol, PROTOCOL_V1);
        assert!(!pool.is_sv2());
        assert_eq!(pool.sv2_channel_type, "extended");
        assert_eq!(pool.mode(), "SV1");
        assert!(pool.decode_coinbase && !pool.share_warning);
    }

    #[test]
    fn a_stratum_v2_entry() {
        let pool = PoolConfig::parse(
            r#"{"stratumProtocol":"SV2","stratumURL":"stratum2+tcp://pool.example:3336/9awtMD5KQgvRUh2yFbjVeT7b6hjipWcAsQHd6wEhgtDT9soosna",
                "stratumPort":3333,"stratumUser":"worker","stratumV2ChannelType":"standard",
                "stratumV2AuthorityPubkey":"9awtMD5KQgvRUh2yFbjVeT7b6hjipWcAsQHd6wEhgtDT9soosna"}"#,
        )
        .unwrap();
        assert!(pool.is_sv2());
        assert_eq!((pool.host(), pool.effective_port()), ("pool.example", 3336));
        assert_eq!(pool.sv2_channel_type, "standard");
        assert!(crate::sv2::authority_key(&pool.sv2_authority_key).is_some());
        assert_eq!(pool.mode(), "SV2 Standard Channel");
        let extended = PoolConfig {
            sv2_channel_type: String::new(),
            ..pool
        };
        assert_eq!(extended.mode(), "SV2 Extended Channel");
    }

    #[test]
    fn a_datum_entry() {
        let pool = PoolConfig::parse(
            r#"{"stratumProtocol":"DATUM","stratumURL":"datum-beta1.mine.ocean.xyz","stratumPort":28915,
                "stratumUser":"bc1qexample","datumNodeURL":"http://192.168.1.20","datumNodeUser":"rpc",
                "datumNodePassword":"secret"}"#,
        )
        .unwrap();
        assert!(pool.is_datum() && !pool.is_sv2());
        assert_eq!(pool.mode(), "DATUM");
        assert_eq!(pool.datum_pool_key(), DATUM_DEFAULT_POOL_KEY);
        assert_eq!(pool.datum_node(), ("192.168.1.20", DATUM_DEFAULT_NODE_PORT));
        assert_eq!(pool.datum_tag(), DATUM_DEFAULT_TAG);
        assert_eq!(
            (
                pool.datum_node_user.as_str(),
                pool.datum_node_password.as_str()
            ),
            ("rpc", "secret")
        );
        let pool = PoolConfig::parse(
            r#"{"stratumProtocol":"DATUM","stratumURL":"10.0.2.2","stratumPort":28915,
                "datumNodeURL":"10.0.2.2:18443","datumNodePort":8332,"datumCoinbaseTag":"my tag",
                "datumPoolPubkey":" 00ff "}"#,
        )
        .unwrap();
        assert_eq!(pool.datum_node(), ("10.0.2.2", 18443));
        assert_eq!(
            (pool.datum_tag(), pool.datum_pool_key()),
            ("my tag", "00ff")
        );
    }

    #[test]
    fn missing_optional_members_take_defaults() {
        let pool =
            PoolConfig::parse(r#"{"stratumURL":"solo.ckpool.org","stratumPort":3333}"#).unwrap();
        assert_eq!(pool.protocol, PROTOCOL_V1);
        assert_eq!(pool.user, "");
        assert!(!pool.extranonce_subscribe);
        assert!(pool.decode_coinbase && pool.share_warning);
        assert_eq!(
            (
                pool.sv2_channel_type.as_str(),
                pool.sv2_authority_key.as_str()
            ),
            ("", "")
        );
    }

    #[test]
    fn empty_or_hostless_entries_are_none() {
        assert_eq!(PoolConfig::parse(""), None);
        assert_eq!(PoolConfig::parse("not json"), None);
        assert_eq!(
            PoolConfig::parse(r#"{"stratumURL":"","stratumPort":3333}"#),
            None
        );
    }

    #[test]
    fn urls_with_scheme_port_or_path() {
        assert_eq!(host_and_port("public-pool.io"), ("public-pool.io", None));
        assert_eq!(
            host_and_port("stratum+tcp://solo.ckpool.org:3333"),
            ("solo.ckpool.org", Some(3333))
        );
        assert_eq!(
            host_and_port(" 192.168.1.10:3334/x "),
            ("192.168.1.10", Some(3334))
        );
        assert_eq!(
            host_and_port("stratum-local://worker@192.168.1.10:3332"),
            ("192.168.1.10", Some(3332))
        );
        let pool = PoolConfig::parse(
            r#"{"stratumURL":"stratum+tcp://h.example:4444","stratumPort":3333}"#,
        )
        .unwrap();
        assert_eq!((pool.host(), pool.effective_port()), ("h.example", 4444));
    }

    #[test]
    fn stratum_v1_in_the_clear_to_another_network_is_insecure() {
        extern crate std;
        let pool = |protocol: &str, url: &str, tls: u8| {
            let json = std::format!(
                r#"{{"stratumProtocol":"{protocol}","stratumURL":"{url}","stratumPort":3333,"stratumTLS":{tls}}}"#
            );
            PoolConfig::parse(&json).unwrap()
        };
        assert!(pool("SV1", "public-pool.io", 0).is_insecure());
        assert!(pool("SV1", "stratum+tcp://public-pool.io:21496", 0).is_insecure());
        assert!(!pool("SV1", "public-pool.io", 1).is_insecure());
        assert!(!pool("SV1", "public-pool.io", 2).is_insecure());
        assert!(!pool("SV2", "pool.example", 0).is_insecure());
        assert!(!pool("DATUM", "datum-beta1.mine.ocean.xyz", 0).is_insecure());
        assert!(!pool("SV1", "192.168.1.81", 0).is_insecure());
        assert!(!pool("SV1", "pool.local", 0).is_insecure());
        // Stratum Local always runs in the clear, its TLS setting aside
        assert!(pool("SL", "sl.example", 1).is_insecure());
        assert!(!pool("SL", "192.168.1.81", 0).is_insecure());
    }
}
