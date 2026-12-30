use redb::{Database, ReadableTable, TableDefinition};
use std::error::Error;

const VOUCHERS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vouchers");

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/etc/librefi/data.redb".to_string());

    let db = Database::open(path)?;
    let write_txn = db.begin_write()?;

    let count;
    {
        let mut table = write_txn.open_table(VOUCHERS_TABLE)?;
        let mut keys = Vec::new();

        for entry in table.iter()? {
            let (key, _) = entry?;
            keys.push(key.value().to_string());
        }

        count = keys.len();

        for key in keys {
            table.remove(key.as_str())?;
        }
    }

    write_txn.commit()?;
    println!("Cleared {count} voucher records.");

    Ok(())
}
