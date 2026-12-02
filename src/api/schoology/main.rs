// todo: implement plugin system using wasm; this will have to do for now

use crate::{
    account::Account, api::schoology::account::SchoologyAccountConfig, error::HandleError,
};
use anyhow;

pub fn init() -> anyhow::Result<Vec<Box<dyn Account>>> {
    Ok(
        match SchoologyAccountConfig::load().handle_err("Failed to read Schoology config") {
            Ok(acc) => vec![Box::new(acc)],
            Err(_) => vec![],
        },
    )
}
