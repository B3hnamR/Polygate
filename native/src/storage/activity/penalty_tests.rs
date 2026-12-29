use super::*;
use sqlx::{Connection, Executor};

async fn fixture() -> SqliteConnection {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("CREATE TABLE requests(model TEXT,time INTEGER,status INTEGER,fault INTEGER)")
        .await
        .unwrap();
    db
}

#[tokio::test]
async fn only_eligible_outcomes_in_the_open_week_count() {
    let mut db = fixture().await;
    db.execute(
        "INSERT INTO requests VALUES
        ('a',100,500,1),('a',100,500,1),('a',100,500,1),('a',100,500,1),
        ('a',100,429,0),('a',99,200,0),
        ('b',100,500,1),('b',100,500,1),('b',100,500,1),('b',100,200,0),('b',100,200,0)",
    )
    .await
    .unwrap();
    let mut ranks = Rankings::load(&mut db, WEEK + 99).await.unwrap();
    assert_eq!(ranks.frame(), "P {\"a\":0,\"b\":4}\n");
    assert_eq!(ranks.expires, Some(WEEK + 100));
    assert_eq!(
        Rankings::load(&mut db, WEEK + 100).await.unwrap().frame(),
        "P {}\n"
    );
    // Simulate fresh committed outcomes using the current clock.
    ranks.expires = Some(now() + WEEK);
    let add = || Change::Add {
        model: "a".into(),
        time: now(),
        fault: false,
    };
    assert_eq!(
        ranks.publish(&mut db, add()).await.unwrap(),
        "P {\"a\":8,\"b\":4}\n"
    );
    assert_eq!(
        ranks.publish(&mut db, add()).await.unwrap(),
        "P {\"a\":4,\"b\":4}\n"
    );
    assert!(ranks.publish(&mut db, add()).await.is_none());
    assert_eq!(
        ranks.publish(&mut db, Change::Clear).await.unwrap(),
        "P {}\n"
    );
    assert_eq!(ranks.expires, None);
}

#[tokio::test]
async fn refresh_failure_preserves_last_good_scores_until_recovery() {
    let mut db = fixture().await;
    let mut ranks = Rankings::default();
    let add = || Change::Add {
        model: "a".into(),
        time: now(),
        fault: true,
    };
    let previous = ranks.publish(&mut db, add()).await.unwrap();
    db.execute("DROP TABLE requests").await.unwrap();
    assert!(ranks.publish(&mut db, Change::Reload).await.is_none());
    assert!(ranks.dirty);
    assert_eq!(ranks.frame(), previous);
    let mut fresh = fixture().await;
    assert_eq!(
        ranks.publish(&mut fresh, Change::Reload).await.unwrap(),
        "P {}\n"
    );
    assert!(!ranks.dirty);
}

#[tokio::test]
async fn local_unavailability_does_not_penalize_a_model() {
    let mut db = fixture().await;
    for (status, fault, frame) in [(503, 0, "P {}\n"), (500, 1, "P {\"penalty/model\":8}\n")] {
        for _ in 0..6 {
            sqlx::query("INSERT INTO requests VALUES ('penalty/model',100,?,?)")
                .bind(status)
                .bind(fault)
                .execute(&mut db)
                .await
                .unwrap();
        }
        assert_eq!(Rankings::load(&mut db, 100).await.unwrap().frame(), frame);
    }
}
