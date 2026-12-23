//! `cargo run --example demo -- /tmp/olaz.sock`: made-up chats for an agent to try (`olaz-mcp /tmp/olaz.sock`).
//! Every question is answered with yes and printed; a message comes in every 20 seconds.

mod world;

#[tokio::main]
async fn main() {
    let path = std::env::args().nth(1).expect("demo <socket>");
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("history.sqlite3");
    let world = world::World::new(&store);
    let server = olaz_mcp::Olaz::new(world.core.clone(), world.app.clone(), &store).unwrap();
    tokio::spawn(olaz_mcp::serve(server, olaz_mcp::listen(path.as_ref()).unwrap()));
    for n in 0.. {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        world.receive(&format!("{}", 6000 + n), ("2000", "Mai Anh"), "Xong chưa?").await;
        println!("{:?}\n{:?}", world.app.asked.lock().unwrap(), world.requests());
    }
}
