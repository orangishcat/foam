use anyhow;
use chrono::{DateTime, Local};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

/// A Schoology course update (an announcement-style post from a course's Edge).
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    pub id: String,
    pub course_id: String,
    pub body: String,
    pub author: String,
    pub created: DateTime<Local>,
    pub last_updated: DateTime<Local>,
    pub likes: i64,
    pub num_comments: i64,
}

/// Replace the cached updates for one course with a freshly fetched batch.
pub fn save_updates(course_id: &str, updates: &[Update]) -> anyhow::Result<()> {
    let mut connection = crate::database::connection()?;
    save_updates_on(&mut connection, course_id, updates)
}

pub(crate) fn save_updates_on(
    connection: &mut Connection,
    course_id: &str,
    updates: &[Update],
) -> anyhow::Result<()> {
    let transaction = connection.transaction()?;
    transaction.execute("DELETE FROM updates WHERE course_id = ?", [course_id])?;
    for update in updates {
        let serialized = serde_rusqlite::to_params_named(update)?;
        transaction.execute(
            "INSERT INTO updates (id, course_id, body, author, created, last_updated, likes, num_comments)
             VALUES (:id, :course_id, :body, :author, :created, :last_updated, :likes, :num_comments)
             ON CONFLICT(course_id, id) DO UPDATE SET body = excluded.body, author = excluded.author,
                 created = excluded.created, last_updated = excluded.last_updated,
                 likes = excluded.likes, num_comments = excluded.num_comments",
            serialized.to_slice().as_slice(),
        )?;
    }
    Ok(transaction.commit()?)
}
