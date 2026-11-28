# Untrusted RPC TLS fixture

`rpc-untrusted-cert.der` and `rpc-untrusted-key.der` are public throwaway material
for a server whose self-signed certificate the production client must reject.
They are not installed as trust roots. The test does not depend on their validity
period: the issuer is untrusted in every case.

Generated locally with LibreSSL 3.3.6:

```sh
openssl req -x509 -newkey rsa:2048 -nodes -keyout fixture.key -out fixture.crt -config rpc-untrusted-cert.cnf -days 3650
openssl x509 -in fixture.crt -outform DER -out rpc-untrusted-cert.der
openssl pkcs8 -topk8 -nocrypt -in fixture.key -outform DER -out rpc-untrusted-key.der
```
