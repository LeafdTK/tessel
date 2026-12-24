use super::*;

impl Hub {
    pub(super) fn connections(&self) -> Response {
        Response::Connections { connections: Vec::new(), shelf: Vec::new(), uses: Vec::new(), added: None }
    }

    pub(super) fn connection_change(&mut self, client: ClientId) -> Result<Response, RpcError> {
        self.only_a_person(client)?;
        Ok(self.connections())
    }
}
