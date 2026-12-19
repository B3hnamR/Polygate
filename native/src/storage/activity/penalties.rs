//! Rolling reliability scores. Only committed model outcomes affect routing.
use super::history::{Clocks, History};
use sqlx::{Row, SqliteConnection};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WEEK: i64 = 7 * 86_400_000;

#[derive(Default)]
struct Count {
    total: i64,
    faults: i64,
}

impl Count {
    fn penalty(&self) -> u8 {
        if self.total < 5 {
            0
        } else if self.faults * 5 >= self.total * 4 {
            8
        } else if self.faults * 2 >= self.total {
            4
        } else {
            0
        }
    }
}

#[derive(Default)]
pub(crate) struct Rankings {
    models: BTreeMap<String, Count>,
    expires: Option<i64>,
    dirty: bool,
}

pub(crate) enum Change {
    Reload,
    Clear,
    Add {
        model: String,
        time: i64,
        fault: bool,
    },
    None,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl Rankings {
    pub async fn start(db: &mut SqliteConnection) -> sqlx::Result<Self> {
        Self::load(db, now()).await
    }

    pub fn delay(&self) -> Duration {
        let wait = self
            .expires
            .map_or(60000, |at| at.saturating_sub(now()).clamp(0, 60000));
        Duration::from_millis(wait as u64)
    }

    pub fn frame(&self) -> String {
        let scores: BTreeMap<_, _> = self
            .models
            .iter()
            .map(|(model, count)| (model, count.penalty()))
            .collect();
        format!(
            "P {}\n",
            serde_json::to_string(&scores).expect("serializable penalty map")
        )
    }

    pub fn change(history: &History, clocks: &Clocks) -> Change {
        match history {
            History::Clear { .. } => Change::Clear,
            History::Append(e) if clocks.will_prune(e.now) => Change::Reload,
            History::Append(e) if e.row.fault || e.row.status < 400 => Change::Add {
                model: e.row.model.clone(),
                time: e.row.time,
                fault: e.row.fault,
            },
            _ => Change::None,
        }
    }

    // Never report a durable write as failed because a later refresh failed.
    // Retry an unavailable snapshot on the next timer or committed change.
    pub async fn publish(&mut self, db: &mut SqliteConnection, change: Change) -> Option<String> {
        match self.update(db, change).await {
            Ok(frame) => frame,
            Err(_) => {
                self.expires = Some(now().saturating_add(1000));
                self.dirty = true;
                None
            }
        }
    }

    async fn update(
        &mut self,
        db: &mut SqliteConnection,
        change: Change,
    ) -> sqlx::Result<Option<String>> {
        let clock = now();
        if matches!(change, Change::Clear) {
            *self = Self::default();
        } else if (self.dirty && !matches!(change, Change::None))
            || matches!(change, Change::Reload)
            || self.expires.is_some_and(|at| at <= clock)
        {
            *self = Self::load(db, clock).await?;
        } else if let Change::Add { model, time, fault } = change {
            let expiry = time.saturating_add(WEEK);
            if expiry <= clock {
                return Ok(None);
            }
            self.expires = Some(self.expires.map_or(expiry, |old| old.min(expiry)));
            let count = self.models.entry(model).or_default();
            let previous = count.penalty();
            count.total += 1;
            count.faults += i64::from(fault);
            if count.total > 1 && previous == count.penalty() {
                return Ok(None);
            }
        } else {
            return Ok(None);
        }
        Ok(Some(self.frame()))
    }

    pub async fn load(db: &mut SqliteConnection, clock: i64) -> sqlx::Result<Self> {
        let mut result = Self::default();
        let rows=sqlx::query("SELECT model,COUNT(*) n,COALESCE(SUM(fault),0) errors,MIN(time) oldest
            FROM requests WHERE time>? AND (fault=1 OR status<400) AND model IS NOT NULL GROUP BY model")
            .bind(clock.saturating_sub(WEEK)).fetch_all(db).await?;
        for row in rows {
            let expiry = row.try_get::<i64, _>("oldest")?.saturating_add(WEEK);
            result.expires = Some(result.expires.map_or(expiry, |old| old.min(expiry)));
            result.models.insert(
                row.try_get("model")?,
                Count {
                    total: row.try_get("n")?,
                    faults: row.try_get("errors")?,
                },
            );
        }
        Ok(result)
    }
}

#[cfg(test)]
#[path = "penalty_tests.rs"]
mod tests;
