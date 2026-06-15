use crate::constants::DEFAULT_OUTPUT_PATH;
use crate::models::cli::Mode;

pub fn parse_args(args: &[String]) -> anyhow::Result<Mode> {
    if args.len() < 2 {
        anyhow::bail!("Insufficient arguments provided.");
    }

    let first_arg = &args[1];

    match first_arg.as_str() {
        "video" => {
            if args.len() < 3 {
                anyhow::bail!("Missing video URL. Usage: tango-rs video <video_url> [output.json]");
            }
            let url = args[2].clone();
            let output_path = args
                .get(3)
                .cloned()
                .unwrap_or_else(|| DEFAULT_OUTPUT_PATH.to_string());
            Ok(Mode::Video { url, output_path })
        }
        "channel" => {
            if args.len() < 4 {
                anyhow::bail!(
                    "Missing channel URL or limit. Usage: tango-rs channel <channel_url> <limit> [output.json]"
                );
            }
            let url = args[2].clone();
            let limit = args[3]
                .parse::<u64>()
                .map_err(|_| anyhow::anyhow!("Invalid limit integer specified."))?;
            let output_path = args
                .get(4)
                .cloned()
                .unwrap_or_else(|| "output.json".to_string());
            Ok(Mode::Channel {
                url,
                limit,
                output_path,
            })
        }
        other => {
            // "auto" or implicit raw inputs
            let (url, limit_str, out) = if other == "auto" {
                if args.len() < 3 {
                    anyhow::bail!("Missing URL. Usage: tango-rs auto <url> [limit] [output.json]");
                }
                (args[2].clone(), args.get(3).cloned(), args.get(4).cloned())
            } else {
                (
                    other.to_string(),
                    args.get(2).cloned(),
                    args.get(3).cloned(),
                )
            };

            // Heuristic to detect if it's a channel or a single video
            let is_channel = url.contains("/channel/")
                || url.contains("/c/")
                || url.contains("/user/")
                || url.contains("@")
                || url.contains("playlist")
                || (!url.contains("watch?v=")
                    && !url.contains("youtu.be/")
                    && !url.contains("/shorts/"));

            if is_channel {
                let limit = limit_str.and_then(|s| s.parse::<u64>().ok()).unwrap_or(5);
                let output_path = out.unwrap_or_else(|| "output.json".to_string());
                Ok(Mode::Channel {
                    url,
                    limit,
                    output_path,
                })
            } else {
                // If it's a single video, and the second argument was a limit number,
                // we treat the subsequent argument as output path.
                let output_path = if let Some(ref s) = limit_str {
                    if s.parse::<u64>().is_ok() {
                        out.unwrap_or_else(|| "output.json".to_string())
                    } else {
                        s.clone()
                    }
                } else {
                    "output.json".to_string()
                };
                Ok(Mode::Video { url, output_path })
            }
        }
    }
}
