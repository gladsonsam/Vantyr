-- The maintained HTTP/3 listener reports its own transport and HTTPS metadata.
ALTER TABLE network_dns_endpoint_intents DROP CONSTRAINT network_dns_endpoint_intents_transport_check;
ALTER TABLE network_dns_endpoint_intents ADD CHECK (transport IN ('udp','tcp','dot','doh','doq','h3'));
ALTER TABLE network_dns_verification_challenges DROP CONSTRAINT network_dns_verification_challenges_transport_check;
ALTER TABLE network_dns_verification_challenges ADD CHECK (transport IN ('udp','tcp','dot','doh','doq','h3'));
ALTER TABLE network_dns_verifications DROP CONSTRAINT network_dns_verifications_transport_check;
ALTER TABLE network_dns_verifications ADD CHECK (transport IN ('udp','tcp','dot','doh','doq','h3'));
