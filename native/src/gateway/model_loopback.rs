use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex},
    sync::oneshot,
    time::timeout,
};

#[tokio::test]
async fn model_loopback() {
    let root = tempfile::tempdir().unwrap();
    let (mut client, reader) = duplex(8192);
    let (writer, replies) = duplex(8192);
    let (ready, _port) = oneshot::channel();
    let (_shutdown, stopping) = oneshot::channel();
    let pipe = tokio::spawn(super::pipe::serve(
        reader,
        writer,
        "synthetic".into(),
        ready,
        root.path().to_owned(),
        stopping,
    ));
    timeout(Duration::from_secs(10),async {
        let mut lines=BufReader::new(replies).lines();
        client.write_all(b"PGI synthetic {}\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap(),"P {}");
        assert_eq!(lines.next_line().await.unwrap().unwrap(),"I ok 0");
        let mut db=crate::storage::models::open(root.path()).await.unwrap();
        let batch=|id:u64,name:&str,removed:&[&str]|{
            let record=serde_json::json!({"id":name,"providerId":"fixture"}).to_string();
            serde_json::json!({"id":id,"updates":[[name,record]],"removed":removed})
        };
        for (frame,reply) in [
            (batch(1,"old",&[]),"M1 ok"),
            (serde_json::json!({"id":2}),"M2 failed"),
            (batch(3,"new",&["old"]),"M3 failed"),
        ]{
            if reply=="M3 failed" {
                sqlx::query("CREATE TRIGGER stop_delete BEFORE DELETE ON models BEGIN SELECT RAISE(ABORT,'disk error'); END").execute(&mut db).await.unwrap();
            }
            client.write_all(format!("PGM synthetic {frame}\n").as_bytes()).await.unwrap();
            assert_eq!(lines.next_line().await.unwrap().unwrap(),reply);
        }
        let ids:Vec<String>=sqlx::query_scalar("SELECT id FROM models").fetch_all(&mut db).await.unwrap();
        assert_eq!(ids,["old"]);
        for id in 4..=5{
            let event=serde_json::json!({"op":"route","id":id,"route":"demo","time":100000,"outcome":"ok"});
            client.write_all(format!("PGW synthetic {event}\n").as_bytes()).await.unwrap();
            assert_eq!(lines.next_line().await.unwrap().unwrap(),format!("W{id} ok"));
        }
        let total:i64=sqlx::query_scalar("SELECT SUM(n) FROM route_outcomes WHERE route='demo'").fetch_one(&mut db).await.unwrap();
        assert_eq!(total,2);
        drop(client);
        pipe.await.unwrap().unwrap();
    }).await.expect("model pipe stalled");
}

#[tokio::test]
async fn model_pipe_refuses_uninitialized_writes() {
    for frame in ["PGM synthetic {}", "PGW synthetic {}"] {
        let temp = tempfile::tempdir().unwrap();
        let (ready, _port) = oneshot::channel();
        let (_shutdown, stopping) = oneshot::channel();
        let result = super::pipe::serve(frame.as_bytes(), tokio::io::sink(), "synthetic".into(), ready,
            temp.path().to_owned(), stopping).await;
        assert!(result.is_err());
        assert!(!temp.path().join("activity.sqlite").exists());
    }
}
