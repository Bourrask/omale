//! Fills a `DbOptions::bundle` directory at packaging time, where there is
//! network: `fetch-bundle <dir> <major>…`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: fetch-bundle <dir> <major>…";
    let dir = std::path::PathBuf::from(args.next().ok_or_else(|| anyhow::anyhow!(usage))?);
    let majors = args
        .map(|m| m.parse::<u64>())
        .collect::<Result<Vec<_>, _>>()?;
    anyhow::ensure!(!majors.is_empty(), usage);
    for archive in omale_embedded_pg::fetch_bundle(&dir, &majors).await? {
        println!("{}", archive.display());
    }
    Ok(())
}
