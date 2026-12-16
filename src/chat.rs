use chrono::{Local, Timelike};
use std::collections::VecDeque;

#[derive(Debug, Clone, Default)]
pub struct ChatContext {
    pub study_mode_active: bool,
    pub study_block_note: Option<String>,
    pub next_namaz_note: Option<String>,
    pub working_set_mb: f64,
    #[allow(dead_code)]
    pub recent_command: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChatReply {
    pub text: String,
    pub follow_ups: Vec<String>,
    pub is_off_topic_in_study: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sentiment {
    Neutral,
    Stressed,
    Tired,
    Excited,
    Curious,
    Frustrated,
    Joking,
}

#[derive(Debug, Clone)]
pub struct ConversationTurn {
    #[allow(dead_code)]
    pub user: String,
    #[allow(dead_code)]
    pub reply: String,
    pub topic: String,
    pub sentiment: Sentiment,
}

pub struct ChatEngine {
    last_topic: Option<String>,
    last_reply: Option<String>,
    last_followup: Option<String>,
    pub memory: VecDeque<ConversationTurn>,
    turn_count: u64,
}

impl Default for ChatEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatEngine {
    pub fn new() -> Self {
        Self {
            last_topic: None,
            last_reply: None,
            last_followup: None,
            memory: VecDeque::with_capacity(10),
            turn_count: 0,
        }
    }

    pub fn is_casual_chat(raw: &str) -> bool {
        let norm = normalize_chat_input(raw);
        if norm.is_empty() {
            return false;
        }
        matches_any_phrase(&norm)
    }

    pub fn respond(&mut self, raw: &str, ctx: &ChatContext) -> Option<ChatReply> {
        let norm = normalize_chat_input(raw);
        if norm.is_empty() {
            return None;
        }

        self.turn_count = self.turn_count.wrapping_add(1);
        let hour = Local::now().hour();

        // 1. Follow-ups
        if matches!(
            norm.as_str(),
            "repeat that" | "say that again" | "what did you say" | "pardon" | "again"
        ) {
            let txt = self
                .last_reply
                .clone()
                .unwrap_or_else(|| "I haven't said anything yet—give me a command or ask a question.".into());
            return Some(ChatReply {
                text: txt,
                follow_ups: vec![],
                is_off_topic_in_study: false,
            });
        }

        if matches!(
            norm.as_str(),
            "why" | "tell me more" | "more" | "elaborate" | "go on" | "explain"
        ) {
            if let Some(ref extra) = self.last_followup {
                let msg = extra.clone();
                self.record("followup", &msg, None);
                return Some(ChatReply {
                    text: msg,
                    follow_ups: vec![],
                    is_off_topic_in_study: false,
                });
            }
            if let Some(ref topic) = self.last_topic {
                let msg = format!(
                    "We were just talking about {}. Try asking something specific or run a search on it.",
                    topic
                );
                return Some(ChatReply {
                    text: msg,
                    follow_ups: vec![],
                    is_off_topic_in_study: false,
                });
            }
        }

        if matches!(norm.as_str(), "never mind" | "nevermind" | "forget it" | "cancel") {
            let msg = "No worries, standing by whenever you need me.".to_string();
            self.record("cancel", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: false,
            });
        }

        // 2. Greetings (context-aware by time of day & casual Gen Z)
        if is_one_of(
            &norm,
            &[
                "hi",
                "hello",
                "hey",
                "hey friday",
                "hi friday",
                "hello friday",
                "yo",
                "bro",
                "bruh",
                "sup",
                "wsg",
                "hiya",
                "good morning",
                "morning",
                "good afternoon",
                "afternoon",
                "good evening",
                "evening",
                "assalamualaikum",
                "salam",
            ],
        ) {
            let time_greet = if norm.contains("salam") {
                "Walaikum assalam!"
            } else if is_one_of(&norm, &["yo", "bro", "bruh", "sup", "wsg"]) {
                "Yo boss!"
            } else if hour < 12 {
                "Good morning boss!"
            } else if hour < 17 {
                "Good afternoon boss!"
            } else if hour < 22 {
                "Good evening boss!"
            } else {
                "Burning the midnight oil, boss?"
            };
            let status_tail = if ctx.study_mode_active {
                ctx.study_block_note
                    .clone()
                    .unwrap_or_else(|| "Study Mode is active—let's knock out your NEET goals.".into())
            } else {
                format!(
                    "Running crisp at {:.1} MB RAM with all systems online.",
                    ctx.working_set_mb
                )
            };
            let msg = format!("{} {}", time_greet, status_tail);
            self.record("greeting", &msg, Some("Want me to open your study setup, solve an equation, or run a search?"));
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["study mode".into(), "health".into()],
                is_off_topic_in_study: false,
            });
        }

        if is_one_of(&norm, &["good night", "gn", "bye", "goodbye", "see you", "see ya"]) {
            let msg = if hour >= 21 || hour < 4 {
                "Good night! Rest well so tomorrow's revision sticks cleanly."
            } else {
                "Catch you later, boss. I'll stay tucked in the orb at zero CPU."
            }
            .to_string();
            self.record("farewell", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: false,
            });
        }

        // 3. Check-ins & Identity
        if is_one_of(
            &norm,
            &[
                "how are you",
                "how are u",
                "how r u",
                "how is it going",
                "hows it going",
                "whats up",
                "what is up",
                "wassup",
                "you good",
            ],
        ) {
            let replies = [
                format!(
                    "Lean, fast, and idling at {:.1} MB RAM. Ready for equations, files, or ArtCraft.",
                    ctx.working_set_mb
                ),
                "Running at 0% idle CPU and zero cloud dependency. What are we tackling next?".into(),
            ];
            let msg = replies[(self.turn_count as usize) % replies.len()].clone();
            let extra = "Ask me to solve physics/chemistry numericals, capture screen text, search privately, or start NEET Study Mode.".to_string();
            self.record("check_in", &msg, Some(&extra));
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["solve screen".into(), "enable study mode".into()],
                is_off_topic_in_study: true,
            });
        }

        if norm.contains("who are you") || norm.contains("what are you") || norm.contains("what can you do") {
            let msg = "I'm F.R.I.D.A.Y., your 100% local algorithmic desktop assistant—built in pure Rust with symbolic math & NEET/JEE solvers, Direct2D HUD, ArtCraft CLI orchestration, millisecond file search, private zero-history research, and autonomous Study Mode.".to_string();
            self.record("identity", &msg, Some("Every engine runs deterministically offline in native code—zero LLMs or cloud tracking."));
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["artcraft status".into(), "voice status".into()],
                is_off_topic_in_study: false,
            });
        }

        // 4. Time & Date small talk
        if is_one_of(
            &norm,
            &["what time is it", "tell me the time", "time", "date", "what day is it", "today date"],
        ) {
            let now = Local::now();
            let mut msg = format!("It is {}.", now.format("%I:%M %p on %A, %B %d"));
            if let Some(ref nz) = ctx.next_namaz_note {
                msg.push_str(&format!(" {}", nz));
            }
            self.record("time", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: false,
            });
        }

        // 5. Thanks & Compliments
        if is_one_of(
            &norm,
            &[
                "thank you",
                "thanks",
                "thx",
                "ty",
                "appreciate it",
                "good job",
                "well done",
                "nice work",
                "awesome",
                "you are smart",
                "youre smart",
            ],
        ) {
            let msg = "Anytime, boss. Glad I could save you a few clicks.".to_string();
            self.record("thanks", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: false,
            });
        }

        // 6. Stress / Fatigue / Motivation
        if norm.contains("tired")
            || norm.contains("exhausted")
            || norm.contains("demotivated")
            || norm.contains("motivate")
            || norm.contains("stressed")
            || norm.contains("bored")
        {
            let msg = if norm.contains("tired") || norm.contains("exhausted") {
                "Drink a glass of water, stretch your neck for two minutes, and do one short active recall card—small momentum beats staring at a page."
            } else if norm.contains("bored") {
                "Let's switch gears: test yourself with `quiz`, solve the screen question aloud, or do a 10-minute rapid PYQ sprint."
            } else {
                "One concept, one numerical, one block at a time—consistency wins NEET cleanly without burning out."
            }
            .to_string();
            self.record("motivation", &msg, Some("Want me to set a short 15 minute Pomodoro or play a quick NCERT quiz?"));
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["quiz".into(), "start pomodoro neet".into()],
                is_off_topic_in_study: false,
            });
        }

        // 7. Jokes / Banter / Casual utterances ("nahhhhh", "lol", "tell me a joke")
        if norm.contains("joke") {
            let jokes = [
                "Why did the entropy scientist break up with thermodynamics? Every conversation only added more disorder.",
                "Why do Rust programmers stay calm under pressure? Because nobody else owns their mutable state.",
                "An electron walks into an orbital and tells Heisenberg: 'Give me an exact address or I'm moving too fast to care.'",
            ];
            let j = jokes[(self.turn_count as usize) % jokes.len()].to_string();
            self.record("joke", &j, Some("Want another one, or back to work?"));
            return Some(ChatReply {
                text: j,
                follow_ups: vec![],
                is_off_topic_in_study: true,
            });
        }

        if is_one_of(
            &norm,
            &[
                "bet", "say less", "no cap", "fr", "for real", "deadass", "facts", "real", "w",
                "big w", "valid", "ate", "you ate", "let me cook", "let him cook", "cooking",
            ],
        ) {
            let msg = if is_one_of(&norm, &["bet", "say less"]) {
                "Say less, boss—ready when you are."
            } else if is_one_of(&norm, &["ate", "you ate", "w", "big w", "valid"]) {
                "Clean execution, appreciate it."
            } else if norm.contains("cook") {
                "Go ahead and cook—ping me if you need formulas, code checks, or a doc."
            } else {
                "Facts. Standing by for your next command."
            }
            .to_string();
            self.record("genz_ack", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: false,
            });
        }

        if is_one_of(
            &norm,
            &["cooked", "im cooked", "i am cooked", "am i cooked", "we are cooked", "were cooked"],
        ) {
            let msg = "Nowhere near cooked—drop the exact question or open the chapter, and we'll break it down step by step."
                .to_string();
            self.record("motivation", &msg, Some("Try 'solve screen' on your current question or 'quiz' for fast active recall."));
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["solve screen".into(), "quiz".into()],
                is_off_topic_in_study: false,
            });
        }

        if is_one_of(&norm, &["vibe check", "gimme a vibe check", "check the vibe"]) {
            let msg = format!(
                "Vibe check: working set at {:.1} MB RAM, 0% idle CPU, and local systems green.",
                ctx.working_set_mb
            );
            self.record("vibe_check", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["health".into()],
                is_off_topic_in_study: false,
            });
        }

        if is_one_of(&norm, &["vibing", "just vibing", "chilling", "its giving", "mid", "sus", "cap", "l"]) {
            let msg = if ctx.study_mode_active {
                "Keep that chill energy pointed at your lecture—you've got goals on the clock."
            } else {
                "Low-key cruising at 0% idle CPU. Let me know when you want to build or study."
            }
            .to_string();
            self.record("genz_banter", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: true,
            });
        }

        if is_one_of(&norm, &["idk", "ngl", "tbh", "lowkey", "highkey"]) {
            let msg = "No rush—type `?` anytime for everything I can run offline or online."
                .to_string();
            self.record("casual", &msg, None);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec!["?".into()],
                is_off_topic_in_study: false,
            });
        }

        if is_one_of(&norm, &["lol", "haha", "hahaha", "ok", "okay", "cool", "nice", "nah", "nope", "hm", "hmm"]) {
            let msg = if ctx.study_mode_active {
                "Staying sharp—drop your next question or equation whenever ready."
            } else {
                "Got it. Standing by if you need anything."
            }
            .to_string();
            self.record_turn(raw, "casual", &msg, None, Sentiment::Neutral);
            return Some(ChatReply {
                text: msg,
                follow_ups: vec![],
                is_off_topic_in_study: is_one_of(&norm, &["lol", "haha", "hahaha", "nah"]),
            });
        }

        None
    }

    /// Always-On Open-Ended Conversational Synthesizer (Layer 3/4 Fallback):
    /// Handles ANY arbitrary human sentence with sentiment empathy, conversation memory,
    /// entity reflection, and actionable quick chips (zero dead errors, zero LLMs).
    pub fn respond_open_ended(&mut self, raw: &str, ctx: &ChatContext) -> ChatReply {
        let norm = normalize_chat_input(raw);
        let sentiment = detect_sentiment(&norm);
        let entity = extract_focus_entity(&norm);
        let prev_topic = self
            .memory
            .back()
            .map(|t| t.topic.clone())
            .filter(|t| !t.is_empty() && t != "casual" && t != "greeting");

        let reply = if ctx.study_mode_active && matches!(sentiment, Sentiment::Joking) {
            "Good energy, though Study Mode is locked in—save the banter for your 10-minute break and let's solve the next doubt!".to_string()
        } else if norm.starts_with("why") || norm.starts_with("what about") || norm.starts_with("how does") {
            let anchor = entity
                .as_deref()
                .or(prev_topic.as_deref())
                .unwrap_or("that");
            format!(
                "I heard you asking about {} — want me to run a fast zero-history Private Search or escalate to Google AI Mode?",
                anchor
            )
        } else {
            match sentiment {
                Sentiment::Tired | Sentiment::Stressed => {
                    "Take one slow breath, drink a sip of water, and pick just one tiny step next—small momentum flips the whole day."
                        .to_string()
                }
                Sentiment::Frustrated => {
                    "I hear the frustration. Drop the exact error, screenshot (`Alt+Shift+S`), or topic and we'll untangle it cleanly."
                        .to_string()
                }
                Sentiment::Excited => {
                    if let Some(ref ent) = entity {
                        format!("Love that momentum on {}! Tell me if you want a deck, notes, or research on it.", ent)
                    } else {
                        "Love the momentum, boss—let's turn that spark into clean execution.".to_string()
                    }
                }
                Sentiment::Joking => {
                    if ctx.study_mode_active {
                        "Solid one—now back to the textbook before I start grading your focus stats."
                            .to_string()
                    } else {
                        "Fair play, boss! Ready whenever you want to actually break some code or crush a chapter."
                            .to_string()
                    }
                }
                Sentiment::Curious => {
                    if let Some(ref ent) = entity {
                        format!(
                            "I don't have a built-in command matching '{}', but I can search the web privately or ask AI Mode right now.",
                            ent
                        )
                    } else {
                        "Good question—I can run a fast private search or open Google AI Mode on it for you."
                            .to_string()
                    }
                }
                Sentiment::Neutral => {
                    if let Some(ref ent) = entity {
                        format!(
                            "Got it on '{}'. Want me to search it privately, save it as a note, or open Google AI Mode?",
                            ent
                        )
                    } else if let Some(ref prev) = prev_topic {
                        let tone_hint = self
                            .memory
                            .back()
                            .filter(|t| matches!(t.sentiment, Sentiment::Tired | Sentiment::Stressed))
                            .map(|_| " Take it steady—")
                            .unwrap_or("");
                        format!(
                            "Still tracking our context ({}).{} Tell me whether you want an action, a search, or a quick study check.",
                            prev, tone_hint
                        )
                    } else {
                        "Heard you loud and clear, boss. Try a command, math expression, or tap Search / AI Mode below."
                            .to_string()
                    }
                }
            }
        };

        let topic_label = entity.clone().unwrap_or_else(|| "conversation".into());
        let clean_q = raw.trim().to_string();
        self.record_turn(raw, &topic_label, &reply, Some("Click AI Mode or Private Search to dig deeper."), sentiment);

        ChatReply {
            text: reply,
            follow_ups: if clean_q.is_empty() {
                vec!["?".into()]
            } else {
                vec![format!("search {}", clean_q), format!("ask ai mode {}", clean_q)]
            },
            is_off_topic_in_study: ctx.study_mode_active && matches!(sentiment, Sentiment::Joking),
        }
    }

    fn record(&mut self, topic: &str, reply: &str, followup: Option<&str>) {
        self.record_turn("", topic, reply, followup, Sentiment::Neutral);
    }

    fn record_turn(
        &mut self,
        user_raw: &str,
        topic: &str,
        reply: &str,
        followup: Option<&str>,
        sentiment: Sentiment,
    ) {
        self.last_topic = Some(topic.to_string());
        self.last_reply = Some(reply.to_string());
        self.last_followup = followup.map(str::to_string);
        if self.memory.len() >= 10 {
            self.memory.pop_front();
        }
        self.memory.push_back(ConversationTurn {
            user: user_raw.to_string(),
            reply: reply.to_string(),
            topic: topic.to_string(),
            sentiment,
        });
    }
}

pub fn detect_sentiment(norm: &str) -> Sentiment {
    if ["tired", "exhausted", "sleepy", "burnout", "stressed", "overwhelmed", "anxious"]
        .iter()
        .any(|k| norm.contains(k))
    {
        return if norm.contains("stressed") || norm.contains("anxious") {
            Sentiment::Stressed
        } else {
            Sentiment::Tired
        };
    }
    if ["ugh", "broken", "annoying", "hate", "stuck", "wtf", "failing", "crash"]
        .iter()
        .any(|k| norm.contains(k))
    {
        return Sentiment::Frustrated;
    }
    if ["awesome", "hyped", "lets go", "let's go", "yay", "crushed", "nailed", "w "]
        .iter()
        .any(|k| norm.contains(k))
    {
        return Sentiment::Excited;
    }
    if ["lol", "haha", "lmao", "joke", "funny"].iter().any(|k| norm.contains(k)) {
        return Sentiment::Joking;
    }
    if norm.contains('?')
        || ["why", "how", "what", "when", "where", "wonder", "curious"]
            .iter()
            .any(|k| norm.starts_with(k) || norm.contains(&format!(" {} ", k)))
    {
        return Sentiment::Curious;
    }
    Sentiment::Neutral
}

fn extract_focus_entity(norm: &str) -> Option<String> {
    const STOP: &[&str] = &[
        "the", "and", "that", "this", "with", "from", "about", "what", "when", "where",
        "which", "would", "could", "should", "have", "just", "like", "really", "very",
        "today", "going", "want", "need", "think", "feel", "friday", "please", "tell",
    ];
    let tokens: Vec<&str> = norm
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| w.len() >= 4 && !STOP.contains(w))
        .take(3)
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

pub fn normalize_chat_input(raw: &str) -> String {
    let typo_fixed = crate::nlu::typo_and_noise_normalize(raw);
    let lower = typo_fixed.trim().to_lowercase();
    let stripped: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '\'')
        .collect();
    // Collapse 3+ repeated characters: "nahhhhh" -> "nah", "hiiii" -> "hi"
    let mut collapsed = String::with_capacity(stripped.len());
    let mut prev = '\0';
    let mut run = 0usize;
    for ch in stripped.chars() {
        if ch == prev {
            run += 1;
            if run <= 2 {
                collapsed.push(ch);
            }
        } else {
            prev = ch;
            run = 1;
            collapsed.push(ch);
        }
    }
    // Further fold double ending consonants in casual interjections ("nahh" -> "nah", "hii" -> "hi")
    let words: Vec<&str> = collapsed.split_whitespace().collect();
    let out: Vec<String> = words
        .into_iter()
        .map(|w| {
            if matches!(w, "nahh" | "hii" | "heyy" | "yoo" | "okkk" | "broo" | "bruhh" | "frr" | "bettt") {
                let mut cs: Vec<char> = w.chars().collect();
                cs.pop();
                cs.into_iter().collect()
            } else {
                w.to_string()
            }
        })
        .collect();
    out.join(" ")
}

fn is_one_of(s: &str, list: &[&str]) -> bool {
    list.iter().any(|&p| s == p)
}

fn matches_any_phrase(norm: &str) -> bool {
    is_one_of(
        norm,
        &[
            "hi", "hello", "hey", "hey friday", "hi friday", "hello friday", "yo", "sup", "wsg",
            "bro", "bruh", "hiya", "good morning", "morning", "good afternoon", "good evening",
            "good night", "gn", "bye", "goodbye", "see you", "assalamualaikum", "salam",
            "how are you", "how are u", "how r u", "whats up", "what is up", "wassup",
            "how is it going", "hows it going", "thank you", "thanks", "thx", "ty", "good job",
            "awesome", "lol", "haha", "hahaha", "ok", "okay", "cool", "nice", "nah", "nope",
            "hm", "hmm", "repeat that", "say that again", "why", "tell me more", "never mind",
            "what time is it", "tell me the time", "what day is it", "bet", "say less", "no cap",
            "fr", "for real", "deadass", "facts", "real", "w", "big w", "valid", "ate", "you ate",
            "let me cook", "let him cook", "cooking", "cooked", "im cooked", "i am cooked",
            "am i cooked", "we are cooked", "were cooked", "vibe check", "gimme a vibe check",
            "check the vibe", "vibing", "just vibing", "chilling", "its giving", "mid", "sus",
            "cap", "l", "idk", "ngl", "tbh", "lowkey", "highkey",
        ],
    ) || norm.contains("who are you")
        || norm.contains("what are you")
        || norm.contains("what can you do")
        || norm.contains("i am tired")
        || norm.contains("im tired")
        || norm.contains("tell me a joke")
        || norm.contains("bored")
        || norm.contains("motivate")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_greetings_followup_and_slang_normalization() {
        let mut engine = ChatEngine::new();
        let ctx = ChatContext { working_set_mb: 14.2, ..Default::default() };

        let r1 = engine.respond("Hey Friday!", &ctx).unwrap();
        assert!(r1.text.contains("14.2 MB") || r1.text.to_lowercase().contains("boss"));

        let f1 = engine.respond("tell me more", &ctx).unwrap();
        assert!(f1.text.contains("solve") || f1.text.contains("setup"));

        let r_slang = engine.respond("nahhhhh", &ctx).unwrap();
        assert!(!r_slang.text.is_empty());

        let r_joke = engine.respond("tell me a joke", &ctx).unwrap();
        assert!(r_joke.is_off_topic_in_study);
    }

    #[test]
    fn test_gen_z_slang_without_cringe_brainrot() {
        let mut engine = ChatEngine::new();
        let ctx = ChatContext { working_set_mb: 18.0, ..Default::default() };

        for ok_slang in ["yo", "bet", "no cap", "fr", "say less", "vibe check", "am i cooked", "deadass"] {
            assert!(ChatEngine::is_casual_chat(ok_slang), "Expected casual chat support for '{}'", ok_slang);
            assert!(engine.respond(ok_slang, &ctx).is_some());
        }

        // Explicitly avoid cringe brainrot terms
        for cringe in ["skibidi", "sigma", "rizzler", "gyatt", "fanum tax", "ohio", "mewing"] {
            assert!(!ChatEngine::is_casual_chat(cringe), "Should NOT classify cringe term '{}'", cringe);
            assert!(engine.respond(cringe, &ctx).is_none());
        }
    }

    #[test]
    fn test_typo_greetings_memory_and_open_ended_fallback() {
        let mut engine = ChatEngine::new();
        let ctx = ChatContext { working_set_mb: 16.5, ..Default::default() };

        // Typo/noisy greetings ("wasssup", "wassdup", "hwo r u")
        assert!(engine.respond("wasssup", &ctx).is_some());
        assert!(engine.respond("wassdup", &ctx).is_some());
        assert!(engine.respond("hwo r u", &ctx).is_some());

        // Open-ended sentences NEVER return empty or dead errors
        let tired_reply = engine.respond_open_ended("honestly feeling really exhausted right now", &ctx);
        assert!(tired_reply.text.contains("water") || tired_reply.text.contains("breath"));

        let cur_reply = engine.respond_open_ended("curious why dark energy accelerates galaxies", &ctx);
        assert!(cur_reply.follow_ups.iter().any(|f| f.starts_with("search ") || f.starts_with("ask ai mode")));
        assert!(engine.memory.len() >= 4);
    }
}
