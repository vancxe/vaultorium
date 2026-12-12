use crate::cli::theme;

pub fn render(color: bool, plain: bool, unicode: bool, width: usize) -> String {
    if plain {
        return "VAULTORIUM\nMEMORY INFRASTRUCTURE\nSELF-HOSTED | RUST | MCP | OBSIDIAN".into();
    }

    let mark = theme::paint(color, theme::PRIMARY, if unicode { "◈" } else { "*" });
    let title = theme::paint(color, theme::TEXT, "VAULTORIUM");
    let tagline = if width < 60 {
        "YOUR MEMORY. YOUR RULES."
    } else {
        "YOUR MEMORY. YOUR MACHINE. YOUR RULES."
    };
    let tagline = theme::paint(color, theme::TEXT, tagline);
    let stack = theme::paint(
        color,
        theme::MUTED,
        if unicode {
            "SELF-HOSTED · RUST · MCP · OBSIDIAN"
        } else {
            "SELF-HOSTED | RUST | MCP | OBSIDIAN"
        },
    );
    format!("{mark}  {title}\n   {tagline}\n   {stack}")
}
