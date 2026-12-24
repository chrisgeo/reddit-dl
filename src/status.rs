use std::path::Path;

use crate::error::Result;
use crate::storage::db::Database;

/// Print download statistics and cursor positions.
pub fn print(db_path: &Path) -> Result<()> {
    if !db_path.exists() {
        println!("No sync data found. Run 'reddit-dl sync' first.");
        return Ok(());
    }

    let db = Database::open(db_path)?;
    let stats = db.get_stats()?;
    let cursors = db.get_all_cursors()?;

    if stats.total_posts == 0 && cursors.is_empty() {
        println!("No sync data found. Run 'reddit-dl sync' first.");
        return Ok(());
    }

    println!("reddit-dl status");
    println!("{}", "=".repeat(60));
    println!("Total posts downloaded: {}", stats.total_posts);
    println!();

    if !stats.posts_by_source.is_empty() {
        println!("Posts by source:");
        // Calculate column widths
        let type_width = stats
            .posts_by_source
            .iter()
            .map(|(t, _, _)| t.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let name_width = stats
            .posts_by_source
            .iter()
            .map(|(_, n, _)| n.len())
            .max()
            .unwrap_or(4)
            .max(4);

        println!(
            "  {:<type_width$}  {:<name_width$}  {:>6}",
            "Type",
            "Name",
            "Posts",
            type_width = type_width,
            name_width = name_width,
        );
        println!(
            "  {}  {}  ------",
            "-".repeat(type_width),
            "-".repeat(name_width),
        );
        for (source_type, source_name, count) in &stats.posts_by_source {
            println!(
                "  {:<type_width$}  {:<name_width$}  {:>6}",
                source_type,
                source_name,
                count,
                type_width = type_width,
                name_width = name_width,
            );
        }
        println!();
    }

    if !cursors.is_empty() {
        println!("Sync cursors (last known position per source):");
        let type_width = cursors
            .iter()
            .map(|(t, _, _, _)| t.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let name_width = cursors
            .iter()
            .map(|(_, n, _, _)| n.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let id_width = cursors
            .iter()
            .map(|(_, _, c, _)| c.last_post_id.len())
            .max()
            .unwrap_or(7)
            .max(7);

        println!(
            "  {:<type_width$}  {:<name_width$}  {:<id_width$}  Last Sync",
            "Type",
            "Name",
            "Last ID",
            type_width = type_width,
            name_width = name_width,
            id_width = id_width,
        );
        println!(
            "  {}  {}  {}  {}",
            "-".repeat(type_width),
            "-".repeat(name_width),
            "-".repeat(id_width),
            "-".repeat(19),
        );
        for (source_type, source_name, cursor, updated_at) in &cursors {
            use chrono::TimeZone;
            let dt = chrono::Utc
                .timestamp_opt(*updated_at, 0)
                .single()
                .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| "unknown".to_string());
            println!(
                "  {:<type_width$}  {:<name_width$}  {:<id_width$}  {}",
                source_type,
                source_name,
                cursor.last_post_id,
                dt,
                type_width = type_width,
                name_width = name_width,
                id_width = id_width,
            );
        }
    }

    Ok(())
}
