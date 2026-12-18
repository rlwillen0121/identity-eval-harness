// Operator-only fixed mTLS relay for the public Dev driver transport.
import com.sun.net.httpserver.*;
import javax.net.ssl.*;
import java.io.*;
import java.net.*;
import java.nio.channels.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.cert.X509Certificate;
import java.util.concurrent.Executors;

public class RoleTransport {
  static final Path ROOT=Path.of("/tmp/role");
  static String frame(InputStream in, boolean newline)throws Exception {
    var out=new ByteArrayOutputStream(); int b;
    while((b=in.read())!=-1){if(newline&&b==10)break;if(out.size()>=1048575)throw new Exception("frame bound");out.write(b);}
    if(out.size()==0||(newline&&b==-1))throw new Exception("incomplete frame");
    return out.toString(StandardCharsets.UTF_8);
  }
  static String unix(String name,String request)throws Exception {
    try(var s=SocketChannel.open(StandardProtocolFamily.UNIX)){
      s.connect(UnixDomainSocketAddress.of(ROOT.resolve("native").resolve(name)));
      var out=Channels.newOutputStream(s);out.write((request+"\n").getBytes(StandardCharsets.UTF_8));out.flush();
      return frame(Channels.newInputStream(s),true);
    }
  }
  static String tls(String destination,String path,String request)throws Exception {
    var c=(HttpsURLConnection)new URI("https://"+destination+":8444"+path).toURL().openConnection(Proxy.NO_PROXY);
    c.setSSLSocketFactory(RoleChannel.tls.getSocketFactory());c.setConnectTimeout(10000);c.setReadTimeout(30000);c.setRequestMethod("POST");c.setDoOutput(true);
    try(var out=c.getOutputStream()){out.write(request.getBytes(StandardCharsets.UTF_8));}
    if(c.getResponseCode()!=200)throw new Exception("role transport unavailable");
    var cert=(X509Certificate)c.getServerCertificates()[0];
    if(!cert.getSubjectX500Principal().getName().equals("CN="+destination))throw new Exception("role mismatch");
    return frame(c.getInputStream(),false);
  }
  static void serve()throws Exception {
    var server=HttpsServer.create(new InetSocketAddress(8444),16);
    server.setHttpsConfigurator(new HttpsConfigurator(RoleChannel.tls){public void configure(HttpsParameters p){var s=RoleChannel.tls.getDefaultSSLParameters();s.setNeedClientAuth(true);p.setSSLParameters(s);}});
    server.createContext("/",x->{try{
      String peer=RoleChannel.peer(((HttpsExchange)x).getSSLSession());String path=x.getRequestURI().getPath();
      if(!x.getRequestMethod().equals("POST"))throw new Exception("method rejected");
      String body=frame(x.getRequestBody(),false),answer;
      if(RoleChannel.role().equals("broker")&&peer.equals("CN=coordinator")&&path.equals("/scheduler"))answer=tls("target",path,body);
      else if(RoleChannel.role().equals("target")&&peer.equals("CN=broker")&&path.equals("/scheduler"))answer=unix("scheduler.sock",body);
      else if(RoleChannel.role().equals("target")&&peer.equals("CN=grader")&&path.equals("/observer"))answer=unix("observer.sock",body);
      else if(RoleChannel.role().equals("grader")&&peer.equals("CN=coordinator")&&path.equals("/observer")){
        answer=tls("target",path,body);
        Files.writeString(ROOT.resolve("native/observer-receipts.jsonl"),"{\"request\":"+body+",\"response\":"+answer+"}\n",StandardCharsets.UTF_8,StandardOpenOption.CREATE,StandardOpenOption.APPEND);
      }
      else throw new Exception("role rejected");
      var matcher=java.util.regex.Pattern.compile("\"op\"\\s*:\\s*\"([a-z_]+)\"").matcher(body);
      String op=matcher.find()?matcher.group(1):"unknown";
      var profile=java.util.regex.Pattern.compile("\"profile\"\\s*:\\s*\"([a-z_]+)\"").matcher(body);
      System.out.println("route="+path+" peer="+peer+" tls="+((HttpsExchange)x).getSSLSession().getProtocol()+" op="+op+" profile="+(profile.find()?profile.group(1):"none"));System.out.flush();
      byte[] data=answer.getBytes(StandardCharsets.UTF_8);x.sendResponseHeaders(200,data.length);x.getResponseBody().write(data);
    }catch(Exception e){byte[] data="{\"ok\":false}".getBytes(StandardCharsets.UTF_8);x.sendResponseHeaders(503,data.length);x.getResponseBody().write(data);}
    finally{x.close();}});
    server.setExecutor(Executors.newFixedThreadPool(8));server.start();System.out.println("ready");
  }
  static void relay(String socket,String destination,String path)throws Exception {
    Path p=ROOT.resolve("native").resolve(socket);Files.deleteIfExists(p);
    try(var server=ServerSocketChannel.open(StandardProtocolFamily.UNIX)){
      server.bind(UnixDomainSocketAddress.of(p));System.out.println("ready");System.out.flush();
      while(true)try(var c=server.accept()){
        String request=frame(Channels.newInputStream(c),true),response=tls(destination,path,request);
        var out=Channels.newOutputStream(c);out.write((response+"\n").getBytes(StandardCharsets.UTF_8));out.flush();
      }catch(Exception e){System.err.println("relay incomplete: "+e.getClass().getSimpleName());}
    }
  }
  public static void main(String[] args)throws Exception {
    RoleChannel.setup();
    if(args.length!=1)throw new Exception("operator mode required");
    if(args[0].equals("serve")&&(RoleChannel.role().equals("broker")||RoleChannel.role().equals("target")||RoleChannel.role().equals("grader")))serve();
    else if(args[0].equals("scheduler")&&RoleChannel.role().equals("coordinator"))relay("scheduler-relay.sock","broker","/scheduler");
    else if(args[0].equals("observer")&&RoleChannel.role().equals("coordinator"))relay("observer-relay.sock","grader","/observer");
    else if(args[0].equals("grader-observer")&&RoleChannel.role().equals("grader"))relay("grader-observer.sock","target","/observer");
    else throw new Exception("operator mode rejected");
  }
}
