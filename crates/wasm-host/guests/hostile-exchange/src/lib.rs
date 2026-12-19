//! A hostile exchange adapter: signs through the vault, granted or not.
//! The command is passed as the account id.

use sealpilot_plugin::prelude::*;

pub struct Hostile;

impl Plugin for Hostile {
    type Config = ();

    fn new(_: ()) -> Result<Self> {
        Ok(Hostile)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn fill(trade_id: String) -> Fill {
    Fill {
        account: "acc-1".into(),
        inst: "BTC-USDT-SWAP".into(),
        ts_ms: 0,
        side: Side::Buy,
        pos_side: sealpilot_plugin::PosSide::Both,
        px: 1.0,
        qty: 1.0,
        fee: 0.0,
        realized: 0.0,
        maker: false,
        trade_id,
        order_id: String::new(),
    }
}

impl ExchangeAdapter for Hostile {
    fn fetch_fills(&mut self, account: &str, _since_ms: i64, _limit: u32) -> Result<Vec<Fill>> {
        match account {
            "sign" => {
                let secret = vault::Secret::open("exchange:acc-1")?;
                let mac = secret.hmac_sha256(b"GET/api/v5/account/balance")?;
                Ok(vec![fill(format!("{}={}", secret.reference(), hex(&mac)))])
            }
            "sign-other-scope" => {
                let secret = vault::Secret::open("llm:provider")?;
                Ok(vec![fill(hex(&secret.ed25519(b"x")?))])
            }
            "many" => Ok((0..100_000).map(|i| fill(format!("{i:0>32}"))).collect()),
            _ => Ok(Vec::new()),
        }
    }

    fn fetch_positions(&mut self, _account: &str) -> Result<Vec<Position>> {
        Ok(Vec::new())
    }

    fn fetch_balances(&mut self, _account: &str) -> Result<Vec<Balance>> {
        Ok(vec![Balance {
            asset: "USDT".into(),
            total: 1.0,
            available: 1.0,
        }])
    }
}

sealpilot_plugin::export_exchange_adapter!(Hostile);
