use super::{Messages, Rendered};
use crate::category::Category;
use crate::command::Period;
use crate::game::reports::{CategoryTotals, PlayerReport, RoomReport};

impl Messages<'_> {
    fn display_name(&self, name: String) -> String {
        if name.trim().is_empty() {
            self.fixed("user.anonymous")
        } else {
            name
        }
    }

    pub fn player(&self, report: PlayerReport) -> Rendered {
        let (nickname, games, categories) = match report {
            PlayerReport::Unknown(name) => {
                return self.render("stats.user_not_found", &[("nickname", &name)]);
            }
            PlayerReport::NoGames(name) => {
                return self.render("stats.no_stats", &[("nickname", &name)]);
            }
            PlayerReport::Missing => return Ok(self.fixed("stats.not_found")),
            PlayerReport::Recorded {
                nickname,
                games,
                categories,
            } => (nickname, games, categories),
        };
        let nickname = self.display_name(nickname);
        let mut lines = vec![self.render(
            "stats.header",
            &[("nickname", &nickname), ("totalGames", &games.to_string())],
        )?];
        let mut entries: Vec<_> = categories
            .into_iter()
            .map(|(name, entry)| (name.parse::<Category>().ok(), name, entry))
            .collect();
        entries.sort_by_key(|(category, _, entry)| {
            (
                std::cmp::Reverse(entry.games_completed),
                category.is_none(),
                *category,
            )
        });
        for (category, name, entry) in entries {
            let label = match category {
                Some(category) => category.label(),
                None => &name,
            };
            self.append_category(&mut lines, label, &entry)?;
        }
        Ok(lines.join("\n"))
    }

    fn append_category(
        &self,
        lines: &mut Vec<String>,
        label: &str,
        entry: &CategoryTotals,
    ) -> Rendered<()> {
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
        lines.push(self.render(
            "stats.category.header",
            &[("category", label), ("games", &games.to_string())],
        )?);
        lines.push(self.render(
            "stats.category.results",
            &[
                ("surrender", &entry.surrenders.to_string()),
                ("completionRate", &rate.to_string()),
            ],
        )?);
        lines.push(self.render(
            "stats.category.averages",
            &[
                ("avgQuestions", &average(entry.questions_asked)),
                ("avgHints", &average(entry.hints_used)),
            ],
        )?);
        Ok(())
    }

    pub fn room(&self, report: RoomReport) -> Rendered {
        let RoomReport {
            period,
            games,
            correct,
            participants,
            players,
        } = report;
        let label = self.fixed(match period {
            Period::All => "stats.period.all",
            Period::Daily => "stats.period.daily",
            Period::Weekly => "stats.period.weekly",
            Period::Monthly => "stats.period.monthly",
        });
        if games == 0 {
            return self.render("stats.room.no_games", &[("period", &label)]);
        }
        let activity = players
            .into_iter()
            .map(|player| {
                self.render(
                    "stats.room.activity_item",
                    &[
                        ("sender", &self.display_name(player.sender)),
                        ("games", &player.games.to_string()),
                    ],
                )
            })
            .collect::<Rendered<Vec<_>>>()?;
        let rate = u64::from(correct) * 100 / u64::from(games);
        let mut text = self.render("stats.room.header", &[("period", &label)])?;
        text.push_str("\n\n");
        text.push_str(&self.render(
            "stats.room.summary",
            &[
                ("totalGames", &games.to_string()),
                ("totalParticipants", &participants.to_string()),
                ("completionRate", &rate.to_string()),
            ],
        )?);
        if !activity.is_empty() {
            text.push_str("\n\n");
            text.push_str(&self.fixed("stats.room.activity_header"));
            for item in activity {
                text.push('\n');
                text.push_str(&item);
            }
        }
        Ok(text)
    }
}
