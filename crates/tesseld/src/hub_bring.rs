use super::*;

pub(super) type Waiting = HashMap<String, Vec<(ClientId, u64, Request)>>;

fn owner(name: &str) -> String {
    name.split('/').next().unwrap_or_default().to_lowercase()
}

impl Hub {
    fn on_disk(&self) -> Vec<String> {
        let grouped = self.settings.groups.iter().flat_map(|g| g.repos.clone());
        let beside = std::fs::read_dir(&self.cfg.projects).into_iter().flatten().flatten().map(|e| e.path().to_string_lossy().into_owned());
        grouped.chain(self.repos_here()).chain(beside).collect()
    }

    pub(super) fn cloned_here(&self, name: &str) -> Option<std::path::PathBuf> {
        self.on_disk().iter().map(|r| crate::projects::expand(r)).find(|r| crate::projects::origin(r).is_some_and(|o| o.eq_ignore_ascii_case(name)))
    }

    pub(super) fn to_bring(&self, repo: &str) -> Option<String> {
        crate::projects::on_github(repo).filter(|n| !crate::projects::expand(repo).is_dir() && self.cloned_here(n).is_none())
    }

    fn may_bring(&self, client: ClientId, name: &str) -> bool {
        let theirs = self.clients.get(&client).is_some_and(|c| c.person) || self.asks_as_foreman(client) && !self.asking_agent(client).is_some_and(|s| self.in_a_dm(s));
        theirs || self.on_disk().iter().filter_map(|r| crate::projects::origin(&crate::projects::expand(r))).any(|o| owner(&o) == owner(name))
    }

    pub(super) fn bring_repo(&mut self, client: ClientId, id: u64, name: String, req: Request) -> Option<Result<Response, RpcError>> {
        if !self.may_bring(client, &name) {
            return Some(Err(RpcError::new(ErrorCode::Conflict, format!("{name} isn't on this machine, and none of the repositories here are from {}, so the person adds this one themselves: in tessel, + beside Projects. Tell them that.", owner(&name)))));
        }
        let key = name.to_lowercase();
        if let Some(waiting) = self.bringing.get_mut(&key) {
            waiting.push((client, id, req));
            return None;
        }
        self.bringing.insert(key, vec![(client, id, req)]);
        let (home, parent, url, tx) = (self.cfg.paths.home.clone(), self.cfg.projects.clone(), format!("{}/{name}", self.cfg.github), self.tx.clone());
        let folder = name.rsplit('/').next().unwrap_or(&name).to_owned();
        let folder = if parent.join(&folder).exists() { name.replace('/', "-") } else { folder };
        tokio::spawn(async move {
            let how = tessel_proto::ProjectHow::Clone { url, name: folder };
            let result = match tokio::task::spawn_blocking(move || crate::projects::make(&home, &parent.to_string_lossy(), &how)).await {
                Ok(made) => made.map(|(dir, _)| dir.to_string_lossy().into_owned()),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(HubMsg::Brought { name, result });
        });
        None
    }

    pub(super) fn brought(&mut self, name: String, result: Result<String, String>) {
        if let Ok(path) = &result {
            eprintln!("tesseld: brought in {name}: {path}");
            self.keep_project(name.rsplit('/').next().unwrap_or(&name), path);
        }
        for (client, id, mut req) in self.bringing.remove(&name.to_lowercase()).unwrap_or_default() {
            let answer = match &result {
                Ok(path) => {
                    if let Request::TaskCreate { repo, .. } = &mut req {
                        *repo = path.clone();
                    }
                    self.request(client, id, req)
                }
                Err(why) => Some(Err(RpcError::new(ErrorCode::Invalid, format!("{name} isn't on this machine, and bringing it in didn't work: {why}")))),
            };
            if let Some(answer) = answer {
                self.respond(client, id, answer);
            }
        }
    }
}
