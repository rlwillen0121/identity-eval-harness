// Candidate-side typed action stream. Destination and role are fixed by the operator.
import javax.net.ssl.*;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.security.cert.X509Certificate;

public class CandidateWorkbench {
  static final int LIMIT=1024*1024;
  static String call(String path,String body)throws Exception {
    var c=(HttpsURLConnection)new URI("https://coordinator:8445"+path).toURL().openConnection(Proxy.NO_PROXY);
    c.setSSLSocketFactory(RoleChannel.tls.getSocketFactory());c.setConnectTimeout(10000);c.setReadTimeout(120000);c.setRequestMethod("POST");c.setDoOutput(true);
    try(var out=c.getOutputStream()){out.write(body.getBytes(StandardCharsets.UTF_8));}
    if(c.getResponseCode()!=200)throw new Exception("workbench channel unavailable");
    var cert=(X509Certificate)c.getServerCertificates()[0];
    if(!cert.getSubjectX500Principal().getName().equals("CN=coordinator"))throw new Exception("workbench role mismatch");
    byte[] data=c.getInputStream().readNBytes(LIMIT+1);if(data.length>LIMIT)throw new Exception("workbench response bound");
    return new String(data,StandardCharsets.UTF_8);
  }
  static String inputLine(InputStream in)throws Exception {
    var bytes=new ByteArrayOutputStream();int b;
    while((b=in.read())!=-1){if(b==10)break;if(bytes.size()>=131072)throw new Exception("turn bound");bytes.write(b);}
    if(b==-1&&bytes.size()==0)return null;
    if(b==-1)throw new Exception("turn must end with newline");
    return bytes.toString(StandardCharsets.UTF_8);
  }
  public static void main(String[] args)throws Exception {
    if(args.length!=0)throw new Exception("fixed workbench client");RoleChannel.setup();
    System.out.print(call("/open","{}"));System.out.flush();String input;
    while((input=inputLine(System.in))!=null){String result=call("/turn",input);System.out.print(result);System.out.flush();if(result.contains("\"session\":\"closed\""))return;}
  }
}
