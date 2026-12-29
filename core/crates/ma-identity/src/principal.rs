use ma_domain::PrincipalId;

/// A verified human identity.
///
/// Private fields, no public constructor. Only trusted code inside this crate
/// can produce a value, after human authentication exists in MA-IMP-03.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HumanPrincipal {
    principal_id: PrincipalId,
}

impl HumanPrincipal {
    // The production credential verifier that calls this lands in MA-IMP-03.
    // Crate-local tests exercise it today.
    #[allow(dead_code)]
    pub(crate) fn verified(principal_id: PrincipalId) -> Self {
        Self { principal_id }
    }

    pub fn principal_id(&self) -> &PrincipalId {
        &self.principal_id
    }
}

/// A verified agent identity derived from a validated integration.
///
/// Distinct from [`HumanPrincipal`]. No conversion exists in either
/// direction, so an agent cannot be substituted where human authorization is
/// required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPrincipal {
    principal_id: PrincipalId,
    integration_id: String,
    owner_user_id: String,
}

impl AgentPrincipal {
    /// Crate-private verified construction (decision D-06,
    /// MA-IMP-00R1-APPROVED-DECISION-REGISTER): the principal id is derived
    /// as `agent:<integration_id>` from a validated integration lookup.
    /// Callers never supply a principal id or any authority-bearing field
    /// beyond the validated integration identity and its owner binding.
    pub(crate) fn verified_agent(
        integration_id: &str,
        owner_user_id: &str,
    ) -> Result<Self, crate::IdentityError> {
        if integration_id.is_empty() || owner_user_id.is_empty() {
            return Err(crate::IdentityError::InvalidCredentials);
        }
        let principal_id = PrincipalId::new(format!("agent:{integration_id}"))
            .map_err(|_| crate::IdentityError::InvalidCredentials)?;
        Ok(Self {
            principal_id,
            integration_id: integration_id.to_owned(),
            owner_user_id: owner_user_id.to_owned(),
        })
    }

    pub fn principal_id(&self) -> &PrincipalId {
        &self.principal_id
    }

    pub fn integration_id(&self) -> &str {
        &self.integration_id
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }
}

/// Either verified identity class. The variant records which resolver ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Human(HumanPrincipal),
    Agent(AgentPrincipal),
}

impl Principal {
    pub fn principal_id(&self) -> &PrincipalId {
        match self {
            Self::Human(principal) => principal.principal_id(),
            Self::Agent(principal) => principal.principal_id(),
        }
    }
}

/// Verified request context. Private fields, no public constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestContext {
    principal: Principal,
    audience: String,
    request_id: String,
}

impl RequestContext {
    /// Crate-private construction from an already resolved principal.
    pub(crate) fn verified(principal: Principal, audience: String, request_id: String) -> Self {
        Self {
            principal,
            audience,
            request_id,
        }
    }

    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    pub fn audience(&self) -> &str {
        &self.audience
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }
}
