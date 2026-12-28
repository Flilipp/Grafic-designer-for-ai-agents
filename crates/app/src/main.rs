mod assistant;
mod cloud;
mod config;
mod core;
mod gamesets;
mod gui;
mod hw;
mod jobs;
mod mcp;
mod plan;
mod postprocess;
mod preview;
mod quality;
mod selftest;
mod sprites;
mod tiles;

use std::sync::Arc;

// shortcut: aplikacja jest konsolowa (potrzebne dla --mcp-stdio i --run-tests), więc GUI zamyka konsolę przy starcie;
// przy dwukliku okno konsoli mignie na chwilę. Upgrade: osobny exe GUI z windows_subsystem="windows".
#[link(name = "kernel32")]
extern "system" {
    fn FreeConsole() -> i32;
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // `truchan.exe --preview model.glb arkusz.png [--clay]`: render modelu 3D bez GUI i bez GPU (arkusz z czterema widokami)
    if let Some(i) = args.iter().position(|a| a == "--preview") {
        let (Some(glb), Some(out)) = (args.get(i + 1), args.get(i + 2)) else {
            anyhow::bail!("użycie: truchan.exe --preview model.glb arkusz.png");
        };
        let mesh = preview::load_glb(glb).map_err(|e| anyhow::anyhow!(e))?;
        let t = std::time::Instant::now();
        let sheet = preview::contact_sheet(&mesh, 384, args.iter().any(|a| a == "--clay"));
        sheet.save(out)?;
        println!("{} trójkątów, normalne w pliku: {}, tekstura {:?}, render 4 widoków {:.0} ms -> {out}", mesh.triangles(), mesh.has_normals(), mesh.texture_size(), t.elapsed().as_secs_f32() * 1000.0);
        return Ok(());
    }

    let core = Arc::new(core::Core::new(config::Config::load()));

    if args.iter().any(|a| a == "--run-tests") {
        std::process::exit(selftest::run_cli(&core));
    }
    if args.iter().any(|a| a == "--mcp-stdio") {
        mcp::serve_stdio(core);
        return Ok(());
    }

    let rt = tokio::runtime::Runtime::new()?;
    let port = core.cfg.http_port;
    if args.iter().any(|a| a == "--mcp-http") {
        return rt.block_on(mcp::serve_http(core, port));
    }

    // Tryb GUI: serwer MCP HTTP w tle. Zajęty port nie blokuje okna, tylko jest zgłaszany na stderr.
    let c = core.clone();
    rt.spawn(async move {
        if let Err(e) = mcp::serve_http(c, port).await {
            eprintln!("MCP HTTP nie wystartował na porcie {port}: {e}");
        }
    });
    unsafe {
        FreeConsole();
    }
    eframe::run_native(
        "Truchan",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default().with_inner_size([960.0, 720.0]),
            // wgpu (DX12/Vulkan): renderer OpenGL dawał puste okno na hybrydowej grafice AMD iGPU + NVIDIA
            renderer: eframe::Renderer::Wgpu,
            ..Default::default()
        },
        Box::new(move |cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(gui::GuiApp::new(core)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI: {e}"))
}
