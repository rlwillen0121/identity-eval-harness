// Candidate-side workbench channel identity only; no target credentials or operator commands.
import javax.net.ssl.*;
import java.nio.file.*;
import java.security.*;
import java.security.cert.*;
import java.util.Arrays;

class RoleChannel {
  static SSLContext tls;
  static String role(){return "candidate";}
  static void setup()throws Exception {
    Path root=Path.of("/tmp/role");
    char[] password=Files.readString(root.resolve("password")).trim().toCharArray();
    KeyStore keys=KeyStore.getInstance("PKCS12");
    try(var in=Files.newInputStream(root.resolve("role.p12"))){keys.load(in,password);}
    var own=(X509Certificate)keys.getCertificate("role");
    X509Certificate issuer;
    try(var in=Files.newInputStream(root.resolve("issuer.pem"))){issuer=(X509Certificate)CertificateFactory.getInstance("X.509").generateCertificate(in);}
    own.checkValidity();own.verify(issuer.getPublicKey());
    if(!own.getSubjectX500Principal().getName().equals("CN=candidate"))throw new Exception("candidate identity required");
    KeyStore trust=KeyStore.getInstance(KeyStore.getDefaultType());trust.load(null,null);trust.setCertificateEntry("issuer",issuer);
    var km=KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());km.init(keys,password);
    var tm=TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());tm.init(trust);
    tls=SSLContext.getInstance("TLSv1.3");tls.init(km.getKeyManagers(),tm.getTrustManagers(),new SecureRandom());Arrays.fill(password,'\0');
  }
}
