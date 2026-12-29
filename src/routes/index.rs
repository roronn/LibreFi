use crate::network::server::{Response, Server};

pub fn index(server: &mut Server) {
    server.get("/", serve_customer_frontend);
    server.get("/redirect", serve_customer_frontend);
}

fn serve_customer_frontend(_req: &crate::network::server::Request, res: &mut Response) {
    match crate::network::server::Asset::get("index.html") {
        Some(file) => {
            res.status = 200;
            res.body = file.data.into_owned();
            res.content_type = String::from("text/html");
        }
        None => {
            res.status = 500;
            res.body = b"Could not load embedded index.html".to_vec();
        }
    }
}
