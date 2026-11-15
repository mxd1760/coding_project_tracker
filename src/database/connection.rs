use sqlite::{Connection, State};
use std::path::Path;

// #[derive(Debug)]
pub struct Database {
    connection: Connection,
}

impl Database {
    pub fn new(db_path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let connection = sqlite::open(db_path)?;
        Ok(Database { connection })
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn execute(&self, sql: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.connection.execute(sql)?;
        Ok(())
    }
}
