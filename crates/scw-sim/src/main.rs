use scw_sim::{SimEvent, SimOptions};

const USAGE: &str = "scw-sim: host simulator for the Windows client

Usage: scw-sim [options]
  --bind <ip>        address to listen on (default 0.0.0.0; 127.0.0.1 for local tests)
  --port <n>         control port (default 47800)
  --video-port <n>   UDP video port (default 47801)
  --name <text>      name shown in the client (default scw-sim)
  --pin <digits>     require this PIN from clients
  --loss <0..1>      drop this fraction of video datagrams
  --max-fps <n>      cap the frame rate (default 60)
  --no-mdns          do not advertise over mDNS
  --quiet            do not print every input event";

fn main() {
    let mut opts = SimOptions::default();
    let mut quiet = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().unwrap_or_else(|| fail(&format!("{name} needs a value")));
        match arg.as_str() {
            "--bind" => opts.bind = value("--bind").parse().unwrap_or_else(|_| fail("bad --bind")),
            "--port" => opts.control_port = value("--port").parse().unwrap_or_else(|_| fail("bad --port")),
            "--video-port" => opts.video_port = value("--video-port").parse().unwrap_or_else(|_| fail("bad --video-port")),
            "--name" => opts.name = value("--name"),
            "--pin" => opts.pin = Some(value("--pin")),
            "--loss" => opts.loss = value("--loss").parse().unwrap_or_else(|_| fail("bad --loss")),
            "--max-fps" => opts.max_fps = value("--max-fps").parse().unwrap_or_else(|_| fail("bad --max-fps")),
            "--no-mdns" => opts.advertise = false,
            "--quiet" => quiet = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => fail(&format!("unknown option {other}")),
        }
    }

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(async move {
        let mut sim = scw_sim::start(opts.clone()).await.unwrap_or_else(|e| fail(&format!("cannot start: {e}")));
        println!(
            "Listening on {} (video UDP {}), name \"{}\"{}{}",
            sim.control_addr,
            sim.video_port,
            opts.name,
            opts.pin.as_ref().map(|p| format!(", PIN {p}")).unwrap_or_default(),
            if opts.advertise { ", advertised over mDNS" } else { "" }
        );
        let mut frames = 0u64;
        let mut bytes = 0usize;
        let mut last = std::time::Instant::now();
        while let Some(ev) = sim.events.recv().await {
            match ev {
                SimEvent::FrameSent { bytes: b, .. } => {
                    frames += 1;
                    bytes += b;
                    if last.elapsed().as_secs() >= 2 {
                        let secs = last.elapsed().as_secs_f64();
                        println!("streaming: {:.1} fps, {:.1} Mbit/s", frames as f64 / secs, bytes as f64 * 8.0 / secs / 1e6);
                        frames = 0;
                        bytes = 0;
                        last = std::time::Instant::now();
                    }
                }
                SimEvent::ClientMessage(m) => {
                    let noisy = matches!(
                        m,
                        scw_proto::control::ClientMessage::MouseMove { .. }
                            | scw_proto::control::ClientMessage::Ping { .. }
                            | scw_proto::control::ClientMessage::Stats { .. }
                    );
                    if !quiet && !noisy {
                        println!("<- {}", serde_json::to_string(&m).unwrap_or_default());
                    }
                    if let scw_proto::control::ClientMessage::Stats { dropped_frames, rtt_ms, .. } = m {
                        if !quiet {
                            println!("client stats: dropped {dropped_frames}, rtt {rtt_ms:.1} ms");
                        }
                    }
                }
                other => println!("{other:?}"),
            }
        }
    });
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}\n\n{USAGE}");
    std::process::exit(2)
}
