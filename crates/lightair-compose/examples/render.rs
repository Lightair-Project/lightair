//! `lightair render` without the app: the same command (`lightair_compose::render_main`), for
//! trying it from a checkout. Copy the built example into a Lightair.app bundle's MacOS folder
//! (beside `lightair`) and run it from there:
//!
//! ```sh
//! cargo build -p lightair-compose --example render
//! cp target/debug/examples/render target/debug/Lightair.app/Contents/MacOS/
//! target/debug/Lightair.app/Contents/MacOS/render <composition folder> -o out.mp4
//! ```

fn main() {
    if let Some(code) = lightair_web::helper_main() {
        std::process::exit(code);
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    std::process::exit(lightair_compose::render_main(std::env::args().skip(1).collect()));
}
