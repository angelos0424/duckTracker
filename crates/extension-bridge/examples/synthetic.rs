//! Run from a private terminal only. The only inputs that advance fake tasks are stdin commands.
mod support;
use extension_bridge::*;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let ext = args.next().expect("usage: synthetic EXTENSION_ID [PORT]");
    let port: u16 = args
        .next()
        .unwrap_or_else(|| "0".into())
        .parse()
        .expect("invalid port");
    assert!(args.next().is_none());
    let f = Arc::new(support::Fixture::default());
    let b = Bridge::bind(([127, 0, 0, 1], port).into(), &ext, f.clone()).await?;
    println!("http://{}", b.addr());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let words: Vec<_> = line.split_ascii_whitespace().collect();
        match words.as_slice() {
            ["approve"] => println!("{}", b.approve_pairing()),
            ["revoke"] => {
                b.revoke();
                println!("revoked")
            }
            ["quit"] => break,
            ["count-checks"] => println!(
                "{}",
                f.history_page(None, usize::MAX)
                    .expect("fixture rows")
                    .len()
            ),
            ["check", id] => println!(
                "{:?}",
                ContentId::parse(id).and_then(|id| f.mark(id, true).ok())
            ),
            [cmd, id, n] => {
                let status = match *cmd {
                    "progress" => Status::Downloading,
                    "complete" => Status::Completed,
                    "fail" => Status::Failed,
                    _ => {
                        println!("invalid command");
                        continue;
                    }
                };
                let result =
                    ContentId::parse(id)
                        .zip(n.parse().ok())
                        .and_then(|(url_id, attempt)| {
                            f.transition(
                                Attempt { url_id, attempt },
                                status,
                                match status {
                                    Status::Downloading => 42,
                                    Status::Completed => 100,
                                    _ => 0,
                                },
                            )
                            .ok()
                        });
                println!("{}", if result.is_some() { "ok" } else { "rejected" });
            }
            _ => println!("unknown command"),
        }
    }
    Ok(())
}
