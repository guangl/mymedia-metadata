//! Run independently of the application. Arguments are kind, title, year and language.
use metadata_providers::refresh::{Job, client::Client};
use serde_json::json;
use std::env;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let kind = args.next().ok_or("missing kind")?;
    let title = args.next().ok_or("missing title")?;
    let year = args.next().ok_or("missing year")?;
    let language = args.next().ok_or("missing language")?;
    let mut job = Job::new(&kind, &title, &language);
    job.year = year;
    job.season = args.next().unwrap_or_default();
    job.episode = args.next().unwrap_or_default();
    let mut client = Client::default();
    if let Some(count) = args.next() {
        client.retries = count.parse()?;
    }
    let answer = client.lookup(job).await?;
    println!(
        "{}",
        json!(answer.map(|(source, id, fields)| json!({"source":source,"id":id,"fields":fields})))
    );
    Ok(())
}
