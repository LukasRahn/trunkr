//! Whether a command line runs until somebody ends it: a server, a watcher, a log that is followed. An
//! agent that rests beside one waits for nothing, so after a restart it stays at rest.

/// What such programs are called.
const PROGRAMS: [&str; 20] = [
    "vite",
    "nodemon",
    "http-server",
    "live-server",
    "serve",
    "webpack-dev-server",
    "browser-sync",
    "json-server",
    "uvicorn",
    "gunicorn",
    "hypercorn",
    "http.server",
    "runserver",
    "ngrok",
    "cloudflared",
    "watchexec",
    "server.js",
    "server.ts",
    "server.mjs",
    "server.py",
];
/// What others are told to do, or a script of theirs is called, that runs on.
const TASKS: [&str; 6] = ["dev", "watch", "serve", "preview", "storybook", "server"];
/// They run the script that is named with them.
const RUNNERS: [&str; 7] = ["npm", "pnpm", "yarn", "bun", "deno", "npx", "bunx"];
/// What it does ends by itself, whatever else is named with it.
const ENDS: [&str; 4] = ["build", "install", "add", "ci"];

/// Whether `line` runs until it is ended, by its words. Of commands behind each other the last one is
/// what still runs.
pub fn runs_on(line: &str) -> bool {
    let line =
        ["2>&1", "1>&2", "&>", ">&"].iter().fold(line.to_lowercase(), |l, to| l.replace(to, " "));
    let line = line.replace("||", ";");
    let mut commands = line.rsplit(['\n', ';', '&']);
    let last = commands.find(|command| !command.trim().is_empty());
    last.is_some_and(|piped| piped.split('|').any(command_runs_on))
}

fn command_runs_on(command: &str) -> bool {
    // A program by its name, wherever it lies.
    let bare = |word: &&str| {
        let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let end = [".exe", ".cmd"].iter().find_map(|end| name.strip_suffix(end));
        end.unwrap_or(name).to_owned()
    };
    let words: Vec<&str> =
        command.split_whitespace().map(|word| word.trim_matches(['"', '\'', '(', ')'])).collect();
    let programs: Vec<String> = words.iter().take(3).map(bare).collect();
    let has = |all: &[&str]| words.iter().any(|word| all.contains(word));
    let Some(first) = programs.first().map(String::as_str) else { return false };
    if has(&["--watch", "--follow"]) {
        return true;
    }
    if has(&ENDS) {
        return false;
    }
    // "dev:web" and "test:watch" are scripts that run on, "build:dev" is none.
    let script = |word: &&str| {
        let (begins, ends) = (word.split(':').next(), word.rsplit(':').next());
        begins.is_some_and(|name| TASKS.contains(&name) || name == "start") || ends == Some("watch")
    };
    let task = match RUNNERS.contains(&first) {
        true => words.iter().skip(1).any(script),
        false => words.get(1).is_some_and(|word| TASKS.contains(word)),
    };
    let program = programs.iter().any(|name| PROGRAMS.contains(&name.as_str()));
    let follows = has(&["-f"]) && ["tail", "journalctl", "docker", "kubectl"].contains(&first);
    let up = ["docker", "docker-compose", "podman"].contains(&first)
        && has(&["up"])
        && !has(&["-d", "--detach"]);
    task || program || follows || up
}

#[cfg(test)]
mod tests {
    use super::runs_on;

    /// WHEN a command is a server, a watcher or a followed log THEN it runs on; one that an agent
    /// waits for does not, whatever is named with it.
    #[test]
    fn a_server_is_told_from_work() {
        let on = [
            "npm run dev",
            "npm run dev > dev.log 2>&1 &",
            "cd web && pnpm --filter shop dev --port 3000",
            "npm run dev | tee dev.log",
            "yarn start",
            "npm run start:dev",
            "next dev",
            "npx vite --host",
            r"C:\repo\node_modules\.bin\vite.cmd",
            "python -m http.server 8000",
            "python manage.py runserver",
            "node server.js",
            "cargo watch -x test",
            "npm run build -- --watch",
            "npm run test:watch",
            "tail -f app.log",
            "docker compose up",
        ];
        for line in on {
            assert!(runs_on(line), "{line}");
        }
        let ends = [
            "npm test",
            "npm run build:dev",
            "npm run build && npm run lint",
            "npm run dev & sleep 5; npm test",
            "cargo test --workspace 2>&1 | tail -5",
            "docker compose up -d",
            "pytest tests/watch",
            "git push origin dev",
            "npm install vite",
            "",
        ];
        for line in ends {
            assert!(!runs_on(line), "{line}");
        }
    }
}
