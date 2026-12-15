#![cfg(windows)]

pub async fn run(mock: bool) -> Result<(), Box<dyn std::error::Error>> {
    let state = legion_app::Client::new(mock)?.snapshot().await?;
    println!("{state:?}");
    Ok(())
}
