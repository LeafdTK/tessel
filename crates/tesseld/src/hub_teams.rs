use super::*;

impl Hub {
    pub(super) fn teams(&self, added: Option<String>) -> Response {
        let teams = crate::team::all(&self.cfg.paths.home);
        let shelf = crate::team::shelf().into_iter().filter(|s| !teams.iter().any(|t| t.id == s.id)).collect();
        Response::Teams { teams, shelf, added }
    }
}
