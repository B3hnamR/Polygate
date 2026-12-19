use super::Entry;
use sqlx::{Connection, SqliteConnection};

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub(crate) enum History {
    Append(Box<Entry>),
    Clear {
        id: u64,
    },
    Event {
        id: u64,
        time: i64,
        level: String,
        source: String,
        message: String,
        detail: Option<String>,
    },
    Purge {
        id: u64,
    },
    Route {
        id: u64,
        time: i64,
        route: String,
        outcome: String,
    },
}

#[derive(Default)]
pub(crate) struct Clocks {
    requests: i64,
    events: i64,
    routes: i64,
}

impl Clocks {
    pub(super) fn will_prune(&self, now: i64) -> bool {
        now.saturating_sub(self.requests) > 60_000
    }
}

impl History {
    pub fn id(&self) -> u64 {
        match self {
            Self::Append(entry) => entry.id,
            Self::Clear { id }
            | Self::Purge { id }
            | Self::Event { id, .. }
            | Self::Route { id, .. } => *id,
        }
    }

    pub async fn commit(self, db: &mut SqliteConnection, clocks: &mut Clocks) -> sqlx::Result<()> {
        match self {
            Self::Append(entry) => entry.commit(db, &mut clocks.requests).await?,
            Self::Clear { .. } => {
                sqlx::query("DELETE FROM requests").execute(db).await?;
            }
            Self::Purge { .. } => {
                sqlx::query("DELETE FROM events").execute(db).await?;
            }
            Self::Event {
                time,
                level,
                source,
                message,
                detail,
                ..
            } => {
                let mut tx = db.begin().await?;
                sqlx::query(
                    "INSERT INTO events(time,level,source,message,detail) VALUES (?,?,?,?,?)",
                )
                .bind(time)
                .bind(level)
                .bind(source)
                .bind(message)
                .bind(detail)
                .execute(&mut *tx)
                .await?;
                let prune = time.saturating_sub(clocks.events) > 60_000;
                if prune {
                    sqlx::query("DELETE FROM events WHERE time < ?")
                        .bind(time - 7 * 86_400_000)
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query("DELETE FROM events WHERE id <= (SELECT id FROM events ORDER BY id DESC LIMIT 1 OFFSET 50000)")
                        .execute(&mut *tx).await?;
                }
                tx.commit().await?;
                if prune {
                    clocks.events = time;
                }
            }
            Self::Route {
                time,
                route,
                outcome,
                ..
            } => {
                let day = time.div_euclid(86_400_000);
                let mut tx = db.begin().await?;
                sqlx::query("INSERT INTO route_outcomes(day,route,outcome,n) VALUES (?,?,?,1) ON CONFLICT(day,route,outcome) DO UPDATE SET n=n+1")
                    .bind(day).bind(route).bind(outcome).execute(&mut *tx).await?;
                let prune = time.saturating_sub(clocks.routes) > 3_600_000;
                if prune {
                    sqlx::query("DELETE FROM route_outcomes WHERE day < ?")
                        .bind(day - 90)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
                if prune {
                    clocks.routes = time;
                }
            }
        }
        Ok(())
    }
}
