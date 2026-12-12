//! Keys for matching Audible catalog items to local DRM-free books.
//!
//! A local book matches a catalog item when their title keys are equal and,
//! where both sides have an author, their author keys are equal too. The keys
//! are stored on both tables (`title_key`, `author_key`) so the match is an
//! indexed join.

use rusqlite::{params, Connection};

/// Normalized title: lowercase letters and digits only, subtitle (after `:`)
/// and bracketed notes like "(Unabridged)" removed, leading article dropped.
pub fn title_key(title: &str) -> String {
    // "Hobbit, The" -> "The Hobbit" (library-style sort titles).
    let main = title.split(':').next().unwrap_or("").trim_end();
    let moved;
    let title = match main.rsplit_once(',') {
        Some((head, tail)) if matches!(tail.trim().to_lowercase().as_str(), "the" | "a" | "an") => {
            moved = format!("{} {head}", tail.trim());
            moved.as_str()
        }
        _ => title,
    };
    let mut s = String::with_capacity(title.len());
    let mut depth = 0u32;
    for c in title.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => break,
            _ if depth > 0 => {}
            c if c.is_alphanumeric() => s.extend(c.to_lowercase()),
            _ => s.push(' '),
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let words = match words.split_first() {
        Some((first, rest)) if !rest.is_empty() && matches!(*first, "the" | "a" | "an") => rest,
        _ => &words[..],
    };
    words.join(" ")
}

/// Surname of the first author, lowercase. Handles "First Last",
/// "Last, First" and lists separated by `;`, `&`, `/` or " and ".
pub fn author_key(authors: &str) -> String {
    let first = authors
        .split([';', '&', '/'])
        .next()
        .unwrap_or("")
        .split(" and ")
        .next()
        .unwrap_or("");
    // "Herbert, Frank" -> "Herbert"; "Frank Herbert, Brian Herbert" -> "Frank Herbert".
    let name = first.split(',').next().unwrap_or("");
    name.split_whitespace()
        .rfind(|w| {
            !matches!(
                w.trim_end_matches('.').to_lowercase().as_str(),
                "jr" | "sr" | "ii" | "iii" | "phd"
            )
        })
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        })
        .unwrap_or_default()
}

/// Fills keys for rows that have none yet (rows written before migration 3).
pub fn backfill(conn: &Connection) -> rusqlite::Result<()> {
    for (table, author_col, pk) in [
        ("books", "author", "id"),
        ("audible_items", "authors", "rowid"),
    ] {
        let mut st = conn.prepare(&format!(
            "SELECT {pk}, title, {author_col} FROM {table} WHERE title_key = '' AND title <> ''"
        ))?;
        let rows: Vec<(i64, String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut up = conn.prepare(&format!(
            "UPDATE {table} SET title_key = ?2, author_key = ?3 WHERE {pk} = ?1"
        ))?;
        for (id, title, author) in rows {
            up.execute(params![id, title_key(&title), author_key(&author)])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_normalize_across_sources() {
        let k = title_key("Dune");
        assert_eq!(k, "dune");
        assert_eq!(title_key("Dune (Unabridged)"), k);
        assert_eq!(title_key("Dune: Book One"), k);
        assert_eq!(title_key("  DUNE!  [Audible Edition]"), k);
        assert_eq!(title_key("The Hobbit"), title_key("Hobbit, The"));
        assert_eq!(title_key("Hobbit, The"), "hobbit");
        assert_eq!(title_key("The"), "the");
        assert_eq!(title_key("Project Hail Mary"), "project hail mary");
        assert_eq!(title_key("Café Society"), "café society");
        assert_eq!(title_key("(Unabridged)"), "");
    }

    #[test]
    fn authors_reduce_to_first_surname() {
        assert_eq!(author_key("Frank Herbert"), "herbert");
        assert_eq!(author_key("Herbert, Frank"), "herbert");
        assert_eq!(author_key("Frank Herbert, Brian Herbert"), "herbert");
        assert_eq!(author_key("Douglas Preston; Lincoln Child"), "preston");
        assert_eq!(author_key("Douglas Preston & Lincoln Child"), "preston");
        assert_eq!(author_key("Douglas Preston and Lincoln Child"), "preston");
        assert_eq!(author_key("Martin Luther King Jr."), "king");
        assert_eq!(author_key("J.R.R. Tolkien"), "tolkien");
        assert_eq!(author_key(""), "");
    }
}
