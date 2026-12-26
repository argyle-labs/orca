use anyhow::{Result, bail};

use crate::abi::AgentRegistration;
use crate::capsink::cap_route;
use crate::serde_json;

pub fn register(reg: &AgentRegistration) -> Result<()> {
    let op_json = serde_json::to_string(reg)?;
    match cap_route("agents.register", &op_json) {
        Some(reply) => {
            reply?;
            Ok(())
        }
        None => bail!("agents.register: no capability sink installed"),
    }
}
