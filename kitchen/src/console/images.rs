use laravel::console::{Console, command};

use crate::actions::box_images;

/// Read the Box image's builds in the Launch Project now, as the scheduler does every 30 minutes,
/// for the Tools page (#576).
#[command("images:read")]
pub async fn read(console: &mut Console) -> laravel::Result<()> {
    let builds = box_images::refresh().await?;
    let image = box_images::current().await?;
    console.info(&format!(
        "Read {builds} builds of the Box image. {} names {}.",
        image.alias,
        image.build.as_deref().unwrap_or("no build the Kitchen knows")
    ));

    Ok(())
}
