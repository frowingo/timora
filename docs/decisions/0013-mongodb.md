# 13. MongoDB through its official driver

Date: 2026-12-25. Status: accepted.

**Decision.** `timora-drivers/src/mongo.rs` uses the official `mongodb` crate
(Apache-2.0) without its optional parts for encryption, compression and other
ways to sign in. MongoDB comes before PostgreSQL, because the owner has data there.

**Why.** It is maintained by MongoDB and knows replica sets, `mongodb+srv` and
SCRAM. Every crate it brings has a permissive licence: MIT, Apache-2.0, Unicode-3.0,
and CDLA-Permissive-2.0 for the list of root certificates.

**Cancelling.** The driver has no call for it, and dropping a future does not
promise that the server stops. So each query runs in a session of its own, and
cancelling sends `killSessions` for that one over a second connection. If the server
does not confirm within five seconds, the connection of the query is closed. The
container tests look at `$currentOp` to see that the server really stopped.

**Connecting.**

- `ConnectionOptions::mongodb` has what only MongoDB needs: SRV, TLS, and the other
  options as they stand in a connection string. They are saved in
  `connections.json`, so an option that can hold a secret must never be kept there.
- Every option is supported, harmless for a tool that only reads, or named to the
  user as not supported. See `Known` in `mongo/address.rs`.
- Not supported: X.509, AWS, Kerberos, LDAP and OIDC sign-in, a client certificate,
  a proxy, and `tlsAllowInvalidHostnames` alone.
- The address given to the driver does not contain the password, so no error can
  repeat it.
- A server without a user needs no password, and the keychain is not touched.

**Cost.** Certificates are checked against Mozilla's list, not the system
keychain. A company with its own authority needs the option `tlsCAFile`. SQL Server
does use the system's list.

**Not verified.** No Atlas cluster was available, and neither was a replica set
with several members or a real SRV record. The message for an address that Atlas
does not allow was tested only with a fake server that refuses in the same way.

**Revisit if** the driver starts to offer cancelling, or users need another way to
sign in.
