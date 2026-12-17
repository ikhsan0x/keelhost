//! `keelhost-agent`: remote node agent (P2).
//!
//! On a remote node it will connect out to the controller over mTLS and
//! drive the local `keelhost-helper`. Single-node installs do not run it.

fn main() -> anyhow::Result<()> {
    anyhow::bail!("keelhost-agent is planned for phase P2 (multi-node) and is not implemented yet")
}
