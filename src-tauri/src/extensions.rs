pub mod catalog;
pub mod contracts;
pub mod mcp_manager;
pub mod router;
pub mod skills;

use crate::store::Store;

pub fn init_store(store: &Store) -> Result<(), String> {
    skills::init_table(store)?;
    mcp_manager::init_tables(store)?;
    contracts::init_tables(store)?;
    Ok(())
}
