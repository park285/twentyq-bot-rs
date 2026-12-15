use super::{fixed, render};
use crate::category::Category;
use crate::command::Period;
use crate::game::reports::{CategoryTotals, PlayerReport, RoomReport};

fn display_name(name: String) -> String {
    if name.trim().is_empty() {
        fixed("user.anonymous")
    } else {
        name
    }
}

pub fn player(report: PlayerReport) -> String {
    let (nickname, games, categories) = match report {
        PlayerReport::Unknown(name) => {
            return render("stats.user_not_found", &[("nickname", &name)]);
        }
        PlayerReport::NoGames(name) => return render("stats.no_stats", &[("nickname", &name)]),
        PlayerReport::Missing => return fixed("stats.not_found"),
        PlayerReport::Recorded {
            nickname,
            games,
            categories,
        } => (nickname, games, categories),
    };
    let nickname = display_name(nickname);
    let mut lines = vec![render(
        "stats.header",
        &[("nickname", &nickname), ("totalGames", &games.to_string())],
    )];
    let mut entries: Vec<_> = categories.into_iter().collect();
    entries.sort_by_key(|(name, entry)| {
        let category = name.parse::<Category>().ok();
        (
            std::cmp::Reverse(entry.games_completed),
            category.is_none(),
            category,
        )
    });
    for (name, entry) in entries {
        append_category(&mut lines, &name, &entry);
    }
    lines.join("\n")
}

fn append_category(lines: &mut Vec<String>, name: &str, entry: &CategoryTotals) {
    let label = match name.parse::<Category>() {
        Ok(category) => category.label(),
        Err(_) => name,
    };
    let games = entry.games_completed;
    let correct = games.saturating_sub(entry.surrenders);
    let rate = u64::from(correct) * 100 / u64::from(games.max(1));
    let average = |n| {
        if games == 0 {
            "0.0".to_owned()
        } else {
            format!("{:.1}", f64::from(n) / f64::from(games))
        }
    };
    lines.push(render(
        "stats.category.header",
        &[("category", label), ("games", &games.to_string())],
    ));
    lines.push(render(
        "stats.category.results",
        &[
            ("surrender", &entry.surrenders.to_string()),
            ("completionRate", &rate.to_string()),
        ],
    ));
    lines.push(render(
        "stats.category.averages",
        &[
            ("avgQuestions", &average(entry.questions_asked)),
            ("avgHints", &average(entry.hints_used)),
        ],
    ));
}

pub fn room(report: RoomReport) -> String {
    let RoomReport {
        period,
        games,
        correct,
        participants,
        players,
    } = report;
    let label = fixed(match period {
        Period::All => "stats.period.all",
        Period::Daily => "stats.period.daily",
        Period::Weekly => "stats.period.weekly",
        Period::Monthly => "stats.period.monthly",
    });
    if games == 0 {
        return render("stats.room.no_games", &[("period", &label)]);
    }
    let activity = players
        .into_iter()
        .map(|player| {
            render(
                "stats.room.activity_item",
                &[
                    ("sender", &display_name(player.sender)),
                    ("games", &player.games.to_string()),
                ],
            )
        })
        .collect::<Vec<_>>();
    let rate = u64::from(correct) * 100 / u64::from(games);
    let mut sections = vec![
        render("stats.room.header", &[("period", &label)]),
        render(
            "stats.room.summary",
            &[
                ("totalGames", &games.to_string()),
                ("totalParticipants", &participants.to_string()),
                ("completionRate", &rate.to_string()),
            ],
        ),
    ];
    if !activity.is_empty() {
        sections.push(format!(
            "{}\n{}",
            fixed("stats.room.activity_header"),
            activity.join("\n")
        ));
    }
    sections.join("\n\n")
}
