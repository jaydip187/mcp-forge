export interface Snippet {
  id: string;
  title: string;
  hint: string;
  code: string;
}

/**
 * How to add one MCP server to common clients. Clients sign in with OAuth
 * when they first connect, so no snippet carries a key or token.
 */
export function connectSnippets(slug: string, url: string): Snippet[] {
  const quoted = /^[A-Za-z0-9_./:@=-]+$/.test(slug) ? slug : `'${slug.replace(/'/g, "'\''")}'`;
  return [
    {
      id: "claude",
      title: "Claude",
      hint: "Settings → Connectors → Add custom connector, then paste this URL. Claude asks you to sign in.",
      code: url,
    },
    {
      id: "claude-code",
      title: "Claude Code",
      hint: "Run in your terminal, then /mcp to sign in.",
      code: `claude mcp add --transport http ${quoted} ${url}`,
    },
    {
      id: "vscode",
      title: "VS Code",
      hint: "In .vscode/mcp.json.",
      code: JSON.stringify({ servers: { [slug]: { type: "http", url } } }, null, 2),
    },
    {
      id: "json",
      title: "Other clients",
      hint: "For clients that read an mcpServers file, such as Cursor's mcp.json.",
      code: JSON.stringify({ mcpServers: { [slug]: { type: "http", url } } }, null, 2),
    },
  ];
}

export interface VerifyInfo {
  tool: string;
  enabled: boolean;
  jwks_url: string;
  issuer: string;
  audience: string;
  header: string;
  ttl_secs: number;
  claims: { name: string; description: string }[];
}

/** Stands in for an access key; the real one is shown only when it is created. */
export const KEY_PLACEHOLDER = "mcpf_YOUR_KEY";

export type ConnectKind = "curl" | "claude-desktop" | "generic-json";

/** The MCP revision whose requests stand alone (no initialize round trip). */
const STATELESS = "2026-07-28";

/** A short server name for client configs: the endpoint's last path segment. */
function serverName(url: string): string {
  try {
    const last = new URL(url).pathname.split("/").filter(Boolean).pop();
    if (last && /^[A-Za-z0-9_-]+$/.test(last)) return last;
  } catch {
    // Not a full URL; fall through.
  }
  return "mcp-forge";
}

/**
 * How a program that holds an access key reaches one MCP endpoint. Without
 * `key` the snippet carries `mcpf_YOUR_KEY`, never a made-up secret.
 */
export function connectSnippet(kind: ConnectKind, url: string, key?: string): string {
  const k = key ?? KEY_PLACEHOLDER;
  const name = serverName(url);
  switch (kind) {
    case "curl": {
      const body = JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/list",
        params: {
          _meta: {
            "io.modelcontextprotocol/protocolVersion": STATELESS,
            "io.modelcontextprotocol/clientCapabilities": {},
          },
        },
      });
      return [
        `curl -sS ${url} \\`,
        `  -H "Authorization: Bearer ${k}" \\`,
        `  -H "Content-Type: application/json" \\`,
        `  -H "Accept: application/json, text/event-stream" \\`,
        `  -H "MCP-Protocol-Version: ${STATELESS}" \\`,
        `  -H "Mcp-Method: tools/list" \\`,
        `  -d '${body}'`,
      ].join("\n");
    }
    case "claude-desktop":
      // Claude Desktop runs local servers; mcp-remote bridges to the HTTP endpoint with the key.
      return JSON.stringify(
        {
          mcpServers: {
            [name]: {
              command: "npx",
              args: ["-y", "mcp-remote", url, "--header", "Authorization:${AUTH_HEADER}"],
              env: { AUTH_HEADER: `Bearer ${k}` },
            },
          },
        },
        null,
        2,
      );
    case "generic-json":
      return JSON.stringify(
        { mcpServers: { [name]: { type: "http", url, headers: { Authorization: `Bearer ${k}` } } } },
        null,
        2,
      );
  }
}

export type VerifyLang = "node" | "python" | "go" | "rust" | "java";

/** A string literal (JSON quoting suits all five languages for these values). */
const q = (s: string) => JSON.stringify(s);

/**
 * How an upstream checks the identity assertion a tool sends: the key set,
 * issuer, audience and header come from `v`, the live configuration.
 * Every example refuses assertions marked `sample`.
 */
export function verifySnippet(lang: VerifyLang, v: VerifyInfo): string {
  switch (lang) {
    case "node":
      return `// npm install jose
import { createRemoteJWKSet, jwtVerify } from "jose";

const JWKS = createRemoteJWKSet(new URL(${q(v.jwks_url)}));

// Express: call with the request; returns the verified claims.
export async function verifyForge(req) {
  const raw = req.get(${q(v.header)}) ?? "";
  const token = raw.replace(/^Bearer\\s+/i, "");
  const { payload } = await jwtVerify(token, JWKS, {
    issuer: ${q(v.issuer)},
    audience: ${q(v.audience)},
    algorithms: ["ES256"],
  });
  if (payload.sample) throw new Error("sample assertions are refused in production");
  return payload; // payload.sub, payload.login, payload.email, payload.tool …
}
`;
    case "python":
      return `# pip install "pyjwt[crypto]"
import jwt

JWKS = jwt.PyJWKClient(${q(v.jwks_url)})

def verify_forge(headers):
    """Flask: verify_forge(request.headers); returns the verified claims."""
    raw = headers.get(${q(v.header)}, "")
    token = raw[7:] if raw.lower().startswith("bearer ") else raw
    key = JWKS.get_signing_key_from_jwt(token)
    claims = jwt.decode(
        token,
        key.key,
        algorithms=["ES256"],
        issuer=${q(v.issuer)},
        audience=${q(v.audience)},
    )
    if claims.get("sample"):
        raise PermissionError("sample assertions are refused in production")
    return claims
`;
    case "go":
      return `// go get github.com/MicahParks/keyfunc/v3 github.com/golang-jwt/jwt/v5
package forge

import (
	"errors"
	"net/http"
	"strings"

	"github.com/MicahParks/keyfunc/v3"
	"github.com/golang-jwt/jwt/v5"
)

var jwks, _ = keyfunc.NewDefault([]string{${q(v.jwks_url)}})

// VerifyForge returns the verified claims of the request's assertion.
func VerifyForge(r *http.Request) (jwt.MapClaims, error) {
	raw := r.Header.Get(${q(v.header)})
	token := strings.TrimPrefix(strings.TrimPrefix(raw, "Bearer "), "bearer ")
	claims := jwt.MapClaims{}
	_, err := jwt.ParseWithClaims(token, claims, jwks.Keyfunc,
		jwt.WithValidMethods([]string{"ES256"}),
		jwt.WithIssuer(${q(v.issuer)}),
		jwt.WithAudience(${q(v.audience)}),
		jwt.WithExpirationRequired(),
	)
	if err != nil {
		return nil, err
	}
	if s, ok := claims["sample"].(bool); ok && s {
		return nil, errors.New("sample assertions are refused in production")
	}
	return claims, nil
}
`;
    case "rust":
      return `// Cargo.toml: jsonwebtoken = "9", reqwest = { version = "0.12", features = ["json"] }, serde_json = "1"
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};

const JWKS_URL: &str = ${q(v.jwks_url)};
const ISSUER: &str = ${q(v.issuer)};
const AUDIENCE: &str = ${q(v.audience)};
const HEADER: &str = ${q(v.header)};

/// The verified claims of the request's assertion (cache the key set in real code).
pub async fn verify_forge(headers: &http::HeaderMap) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let raw = headers.get(HEADER).ok_or("no assertion")?.to_str()?;
    let token = raw.strip_prefix("Bearer ").unwrap_or(raw);
    let kid = decode_header(token)?.kid.ok_or("no kid")?;
    let set: JwkSet = reqwest::get(JWKS_URL).await?.json().await?;
    let jwk = set.find(&kid).ok_or("unknown kid")?;
    let mut v = Validation::new(Algorithm::ES256);
    v.set_issuer(&[ISSUER]);
    v.set_audience(&[AUDIENCE]);
    let claims = decode::<serde_json::Value>(token, &DecodingKey::from_jwk(jwk)?, &v)?.claims;
    if claims.get("sample").and_then(|s| s.as_bool()) == Some(true) {
        return Err("sample assertions are refused in production".into());
    }
    Ok(claims)
}
`;
    case "java":
      return `// Maven: com.nimbusds:nimbus-jose-jwt
import com.nimbusds.jose.JWSAlgorithm;
import com.nimbusds.jose.jwk.source.JWKSource;
import com.nimbusds.jose.jwk.source.JWKSourceBuilder;
import com.nimbusds.jose.proc.JWSVerificationKeySelector;
import com.nimbusds.jose.proc.SecurityContext;
import com.nimbusds.jwt.JWTClaimsSet;
import com.nimbusds.jwt.proc.DefaultJWTClaimsVerifier;
import com.nimbusds.jwt.proc.DefaultJWTProcessor;
import jakarta.servlet.http.HttpServletRequest;
import java.net.URL;
import java.util.Set;

public final class ForgeVerifier {
    private final DefaultJWTProcessor<SecurityContext> processor = new DefaultJWTProcessor<>();

    public ForgeVerifier() throws Exception {
        JWKSource<SecurityContext> keys = JWKSourceBuilder.create(new URL(${q(v.jwks_url)})).build();
        processor.setJWSKeySelector(new JWSVerificationKeySelector<>(JWSAlgorithm.ES256, keys));
        processor.setJWTClaimsSetVerifier(new DefaultJWTClaimsVerifier<>(
            ${q(v.audience)},
            new JWTClaimsSet.Builder().issuer(${q(v.issuer)}).build(),
            Set.of("sub", "exp", "iat", "jti")));
    }

    public JWTClaimsSet verify(HttpServletRequest request) throws Exception {
        String raw = request.getHeader(${q(v.header)});
        String token = raw != null && raw.regionMatches(true, 0, "Bearer ", 0, 7) ? raw.substring(7) : raw;
        JWTClaimsSet claims = processor.process(token, null);
        if (Boolean.TRUE.equals(claims.getBooleanClaim("sample"))) {
            throw new SecurityException("sample assertions are refused in production");
        }
        return claims;
    }
}
`;
  }
}
