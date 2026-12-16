//! Jetons de redirection signés : HMAC-SHA256, TTL court, scope contenu + utilisateur.

use hmac::{Hmac, Mac};
use sha2::Sha256;
use time::OffsetDateTime;

use crate::domain::{LocalId, MemberId};
use crate::error::{Error, Result};
use crate::identity::HubUser;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
pub struct StreamToken {
    pub member: MemberId,
    pub content_id: LocalId,
    pub user: HubUser,
    pub exp: OffsetDateTime,
}

impl StreamToken {
    /// Payload signé : `<membre>.<contenu>.<user>.<exp_unix>`.
    fn payload(&self) -> String {
        format!(
            "{}.{}.{}.{}",
            self.member,
            self.content_id,
            self.user.0,
            self.exp.unix_timestamp()
        )
    }

    /// `payload.signature-hex`.
    pub fn sign(&self, secret: &[u8]) -> String {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(secret)
            .expect("HMAC accepte toute longueur de clé");
        mac.update(self.payload().as_bytes());
        let signed = format!(
            "{}.{}",
            self.payload(),
            hex::encode(mac.finalize().into_bytes())
        );
        // **Métrique stream** (issue #22 / F1) : jeton émis = oui, avec sa TTL
        // et son scope — **jamais la valeur du jeton** (invariant §3).
        tracing::info!(metric = "stream.token", member = %self.member, user = %self.user.0, exp_unix = self.exp.unix_timestamp(), token_issued = true, "jeton de flux signé émis");
        signed
    }

    /// Vérifie la signature puis l'expiration. TTL bornée côté vérification.
    pub fn verify(raw: &str, secret: &[u8]) -> Result<Self> {
        let (payload, sig) = raw.rsplit_once('.').ok_or(Error::InvalidStreamToken)?;
        let mut mac = <HmacSha256 as Mac>::new_from_slice(secret)
            .expect("HMAC accepte toute longueur de clé");
        mac.update(payload.as_bytes());
        let given = hex::decode(sig).map_err(|_| Error::InvalidStreamToken)?;
        mac.verify_slice(&given)
            .map_err(|_| Error::InvalidStreamToken)?;

        let mut parts = payload.rsplitn(4, '.');
        let exp = parts.next().and_then(|v| v.parse::<i64>().ok());
        let user = parts.next();
        let content = parts.next();
        let member = parts.next();
        let (Some(exp), Some(user), Some(content), Some(member)) = (exp, user, content, member)
        else {
            return Err(Error::InvalidStreamToken);
        };
        let exp =
            OffsetDateTime::from_unix_timestamp(exp).map_err(|_| Error::InvalidStreamToken)?;
        if exp < OffsetDateTime::now_utc() {
            return Err(Error::InvalidStreamToken);
        }
        Ok(Self {
            member: MemberId(member.to_string()),
            content_id: LocalId(content.to_string()),
            user: HubUser(user.to_string()),
            exp,
        })
    }
}
