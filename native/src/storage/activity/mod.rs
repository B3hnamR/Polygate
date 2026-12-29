use serde::Deserialize;
use sqlx::SqliteConnection;
#[cfg(test)]
use sqlx::Connection;

#[cfg(test)]
pub(crate) mod history;
#[cfg(test)]
pub(crate) mod penalties;
#[cfg(test)]
mod retention;
#[cfg(test)]
mod tests;

#[cfg(test)]
#[derive(Deserialize)]
pub(crate) struct Entry {
    pub id: u64,
    row: Row,
    now: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) time: i64,
    pub(crate) model: String,
    pub(crate) provider: String,
    pub(crate) protocol: String,
    pub(crate) route: String,
    pub(crate) status: i64,
    pub(crate) ms: i64,
    pub(crate) input: i64,
    pub(crate) output: i64,
    pub(crate) error: String,
    pub(crate) key_id: String,
    #[serde(default)]
    pub(crate) fault: bool,
    pub(crate) detail: Option<String>,
    pub(crate) session: Option<String>,
    pub(crate) account_id: Option<String>,
    #[serde(default)]
    pub(crate) spent: Vec<Attempt>,
}

#[derive(Deserialize)]
pub(crate) struct Attempt {
    pub(crate) model: String,
    pub(crate) route: String,
    pub(crate) input: i64,
    pub(crate) output: i64,
}

#[cfg(test)]
impl Entry {
    pub async fn commit(self, db: &mut SqliteConnection, last_prune: &mut i64) -> sqlx::Result<()> {
        let mut tx = db.begin().await?;
        let r = self.row;
        r.insert(&mut tx).await?;
        let prune = self.now.saturating_sub(*last_prune) > 60_000;
        if prune {
            retention::prune(&mut tx, self.now).await?;
        }
        tx.commit().await?;
        if prune {
            *last_prune = self.now;
        }
        Ok(())
    }
}

impl Row {
    pub(crate) async fn insert(self, db: &mut SqliteConnection) -> sqlx::Result<()> {
        let r = self;
        let day = r.time.div_euclid(86_400_000);
        let hour = r.time.div_euclid(3_600_000);
        let failed = i64::from(r.status >= 400);
        let account = r.account_id.as_deref().filter(|v| !v.is_empty());
        sqlx::query(include_str!("requests.sql"))
            .bind(&r.id)
            .bind(r.time)
            .bind(&r.model)
            .bind(&r.provider)
            .bind(&r.protocol)
            .bind(&r.route)
            .bind(r.status)
            .bind(r.ms)
            .bind(r.input)
            .bind(r.output)
            .bind(&r.error)
            .bind(&r.key_id)
            .bind(r.fault)
            .bind(r.detail.as_deref())
            .bind(r.session.as_deref().filter(|v| !v.is_empty()))
            .bind(account)
            .execute(&mut *db)
            .await?;

        // Attribute one request to the final route and tokens to each attempt.
        let (input, output) = if r.spent.is_empty() {
            (r.input, r.output)
        } else {
            (0, 0)
        };
        sqlx::query(include_str!("usage_daily.sql"))
            .bind(day)
            .bind(&r.model)
            .bind(&r.route)
            .bind(1_i64)
            .bind(failed)
            .bind(input)
            .bind(output)
            .bind(r.ms)
            .execute(&mut *db)
            .await?;
        for part in r.spent {
            if part.input == 0 && part.output == 0 {
                continue;
            }
            sqlx::query(include_str!("usage_daily.sql"))
                .bind(day)
                .bind(part.model)
                .bind(part.route)
                .bind(0_i64)
                .bind(0_i64)
                .bind(part.input)
                .bind(part.output)
                .bind(0_i64)
                .execute(&mut *db)
                .await?;
        }
        sqlx::query(include_str!("usage_hourly.sql"))
            .bind(hour)
            .bind(failed)
            .bind(r.input)
            .bind(r.output)
            .bind(r.ms)
            .execute(&mut *db)
            .await?;
        for (sql, key) in [
            (
                include_str!("usage_keys_daily.sql"),
                // Keep the empty ID for the "No key" group.
                Some(r.key_id.as_str()),
            ),
            (include_str!("usage_accounts_daily.sql"), account),
        ] {
            if let Some(key) = key {
                sqlx::query(sql)
                    .bind(day)
                    .bind(key)
                    .bind(failed)
                    .bind(r.input)
                    .bind(r.output)
                    .bind(r.ms)
                    .execute(&mut *db)
                    .await?;
            }
        }
        Ok(())
    }
}
