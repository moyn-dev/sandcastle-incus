use std::process::ExitCode;

// mimalloc handles a server's many small, short-lived allocations across threads faster than the system allocator...
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let needs = app::assets::needs(std::env::args_os().skip(1));
    if let Err(error) = app::assets::prepare(needs) {
        eprintln!("kitchen: cannot write the embedded page assets: {error}");
        return ExitCode::FAILURE;
    }

    app::configure().run()
}
