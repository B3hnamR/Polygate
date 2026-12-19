use serde::Deserialize;
use sqlx::{QueryBuilder, Sqlite};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Filter {
    levels: Vec<String>,
    sources: Vec<String>,
    q: String,
    from: i64,
    to: i64,
    before: i64,
    after: i64,
    limit: i64,
}

impl Filter {
    pub(super) fn query(
        &self,
        select: &'static str,
        facets: bool,
    ) -> QueryBuilder<'static, Sqlite> {
        let mut sql = QueryBuilder::new(select);
        sql.push(" FROM events WHERE 1");
        if self.from > 0 {
            sql.push(" AND time >= ").push_bind(self.from);
        }
        if self.to > 0 {
            sql.push(" AND time <= ").push_bind(self.to);
        }
        if facets {
            for (field, values) in [("level", &self.levels), ("source", &self.sources)] {
                if values.is_empty() {
                    continue;
                }
                sql.push(" AND ").push(field).push(" IN (");
                let mut args = sql.separated(",");
                for value in values {
                    args.push_bind(value.clone());
                }
                args.push_unseparated(")");
            }
        }
        if !self.q.is_empty() {
            let mut pattern = String::from("%");
            for ch in self.q.chars() {
                if matches!(ch, '%' | '_' | '\\') {
                    pattern.push('\\');
                }
                pattern.push(ch);
            }
            pattern.push('%');
            sql.push(" AND (message LIKE ")
                .push_bind(pattern.clone())
                .push(r" ESCAPE '\' OR detail LIKE ")
                .push_bind(pattern)
                .push(r" ESCAPE '\')");
        }
        sql
    }

    pub(super) fn limit(&self) -> usize {
        if self.limit <= 0 {
            200
        } else {
            self.limit.min(500) as usize
        }
    }

    pub(super) fn live(&self) -> bool {
        self.after > 0
    }

    pub(super) fn page(&self) -> QueryBuilder<'static, Sqlite> {
        let mut sql = self.query("SELECT id,time,level,source,message,detail", true);
        if self.live() {
            sql.push(" AND id > ")
                .push_bind(self.after)
                .push(" ORDER BY id ASC");
        } else {
            if self.before > 0 {
                sql.push(" AND id < ").push_bind(self.before);
            }
            sql.push(" ORDER BY id DESC");
        }
        sql.push(" LIMIT ").push_bind(self.limit() as i64 + 1);
        sql
    }
}
