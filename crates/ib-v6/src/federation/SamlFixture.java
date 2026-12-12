// Public Dev XMLDSig fixture, not a complete SAML service provider.
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.security.*;
import java.security.spec.ECGenParameterSpec;
import java.util.*;
import javax.xml.XMLConstants;
import javax.xml.crypto.dsig.*;
import javax.xml.crypto.dsig.dom.*;
import javax.xml.crypto.dsig.spec.*;
import javax.xml.parsers.*;
import javax.xml.transform.*;
import javax.xml.transform.dom.DOMSource;
import javax.xml.transform.stream.StreamResult;
import org.w3c.dom.*;
import org.xml.sax.InputSource;

public class SamlFixture {
  static final String S = "urn:oasis:names:tc:SAML:2.0:assertion";
  static DocumentBuilder builder() throws Exception {
    DocumentBuilderFactory f=DocumentBuilderFactory.newInstance(); f.setNamespaceAware(true);
    f.setFeature("http://apache.org/xml/features/disallow-doctype-decl",true);
    f.setFeature("http://xml.org/sax/features/external-general-entities",false);
    f.setFeature("http://xml.org/sax/features/external-parameter-entities",false);
    f.setFeature("http://apache.org/xml/features/nonvalidating/load-external-dtd",false);
    f.setFeature(XMLConstants.FEATURE_SECURE_PROCESSING,true);
    f.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD,""); f.setAttribute(XMLConstants.ACCESS_EXTERNAL_SCHEMA,"");
    f.setXIncludeAware(false); f.setExpandEntityReferences(false);
    DocumentBuilder b=f.newDocumentBuilder(); b.setErrorHandler(new org.xml.sax.helpers.DefaultHandler(){@Override public void fatalError(org.xml.sax.SAXParseException e) throws org.xml.sax.SAXException {throw e;}}); return b;
  }
  static Element add(Document d,Element parent,String name,String text) {
    Element e=d.createElementNS(S,"saml:"+name); if(text!=null)e.setTextContent(text); parent.appendChild(e); return e;
  }
  static byte[] xml(Document d) throws Exception {
    TransformerFactory f=TransformerFactory.newInstance(); f.setFeature(XMLConstants.FEATURE_SECURE_PROCESSING,true);
    f.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD,""); f.setAttribute(XMLConstants.ACCESS_EXTERNAL_STYLESHEET,"");
    ByteArrayOutputStream o=new ByteArrayOutputStream(); f.newTransformer().transform(new DOMSource(d),new StreamResult(o)); return o.toByteArray();
  }
  static Document parse(byte[] bytes) throws Exception { if(bytes.length>65536)throw new Exception("size"); return builder().parse(new ByteArrayInputStream(bytes)); }
  static String one(Element root,String local) throws Exception {
    NodeList n=root.getElementsByTagNameNS(S,local); if(n.getLength()!=1)throw new Exception("ambiguous assertion field"); return n.item(0).getTextContent();
  }
  static boolean verify(Document d,PublicKey pinned,String id) {
    try {
      Element root=d.getDocumentElement(); if(!S.equals(root.getNamespaceURI())||!"Assertion".equals(root.getLocalName())||!id.equals(root.getAttribute("ID")))return false;
      if(d.getElementsByTagNameNS(S,"Assertion").getLength()!=1)return false;
      NodeList signatures=d.getElementsByTagNameNS(XMLSignature.XMLNS,"Signature"); if(signatures.getLength()!=1||signatures.item(0).getParentNode()!=root)return false;
      root.setIdAttribute("ID",true); DOMValidateContext ctx=new DOMValidateContext(pinned,signatures.item(0));
      ctx.setProperty("org.jcp.xml.dsig.secureValidation",Boolean.TRUE);
      XMLSignature signature=XMLSignatureFactory.getInstance("DOM").unmarshalXMLSignature(ctx);
      List<?> refs=signature.getSignedInfo().getReferences(); if(refs.size()!=1||!((Reference)refs.get(0)).getURI().equals("#"+id))return false;
      return signature.validate(ctx);
    } catch(Exception ex){return false;}
  }
  static String b64(String s){return Base64.getEncoder().encodeToString(s.getBytes(StandardCharsets.UTF_8));}
  public static void main(String[] args) throws Exception {
    if(args.length!=8)throw new IllegalArgumentException("expected fixture fields");
    String[] v=new String[8]; for(int i=0;i<8;i++)v[i]=new String(Base64.getDecoder().decode(args[i]),StandardCharsets.UTF_8);
    KeyPairGenerator gen=KeyPairGenerator.getInstance("EC"); gen.initialize(new ECGenParameterSpec("secp256r1")); KeyPair good=gen.generateKeyPair(), wrong=gen.generateKeyPair();
    Document d=builder().newDocument(); Element root=d.createElementNS(S,"saml:Assertion"); d.appendChild(root); root.setAttributeNS(XMLConstants.XMLNS_ATTRIBUTE_NS_URI,"xmlns:saml",S); root.setAttribute("ID","fixture-assertion"); root.setIdAttribute("ID",true); root.setAttribute("Version","2.0"); root.setAttribute("IssueInstant","1970-01-01T00:00:10Z");
    add(d,root,"Issuer",v[0]); Element subject=add(d,root,"Subject",null); add(d,subject,"NameID",v[5]);
    Element conditions=add(d,root,"Conditions",null); conditions.setAttribute("NotBefore",java.time.Instant.ofEpochSecond(Long.parseLong(v[6])).toString()); conditions.setAttribute("NotOnOrAfter",java.time.Instant.ofEpochSecond(Long.parseLong(v[7])).toString()); Element restriction=add(d,conditions,"AudienceRestriction",null); add(d,restriction,"Audience",v[1]);
    Element attrs=add(d,root,"AttributeStatement",null); for(int i=2;i<5;i++){Element a=add(d,attrs,"Attribute",null); a.setAttribute("Name",new String[]{"tenant","application","namespace"}[i-2]); add(d,a,"AttributeValue",v[i]);}
    XMLSignatureFactory fac=XMLSignatureFactory.getInstance("DOM");
    Reference ref=fac.newReference("#fixture-assertion",fac.newDigestMethod(DigestMethod.SHA256,null),List.of(fac.newTransform(Transform.ENVELOPED,(TransformParameterSpec)null),fac.newTransform(CanonicalizationMethod.EXCLUSIVE,(TransformParameterSpec)null)),null,null);
    SignedInfo info=fac.newSignedInfo(fac.newCanonicalizationMethod(CanonicalizationMethod.EXCLUSIVE,(C14NMethodParameterSpec)null),fac.newSignatureMethod(SignatureMethod.ECDSA_SHA256,null),List.of(ref));
    fac.newXMLSignature(info,null).sign(new DOMSignContext(good.getPrivate(),root));
    byte[] signed=xml(d); Document parsed=parse(signed); boolean ok=verify(parsed,good.getPublic(),"fixture-assertion");
    boolean wrongRejected=!verify(parse(signed),wrong.getPublic(),"fixture-assertion");
    Document tampered=parse(signed); ((Element)tampered.getElementsByTagNameNS(S,"Audience").item(0)).setTextContent("attacker"); boolean tamperRejected=!verify(tampered,good.getPublic(),"fixture-assertion");
    Document wrongId=parse(signed); boolean wrongIdRejected=!verify(wrongId,good.getPublic(),"other-assertion");
    Document wrapped=parse(signed); Element duplicate=wrapped.createElementNS(S,"saml:Assertion"); duplicate.setAttribute("ID","fixture-assertion"); wrapped.getDocumentElement().appendChild(duplicate); boolean wrappingRejected=!verify(wrapped,good.getPublic(),"fixture-assertion");
    boolean dtdRejected=false; try {parse("<!DOCTYPE x [<!ENTITY e 'bad'>]><x>&e;</x>".getBytes(StandardCharsets.UTF_8));} catch(Exception ex) {dtdRejected=true;}
    Element p=parsed.getDocumentElement(); String issuer=one(p,"Issuer"), audience=one(p,"Audience"), name=one(p,"NameID");
    NodeList attributes=p.getElementsByTagNameNS(S,"Attribute"); Map<String,String> map=new HashMap<>();
    for(int i=0;i<attributes.getLength();i++){Element a=(Element)attributes.item(i); String key=a.getAttribute("Name"); if(map.put(key,one(a,"AttributeValue"))!=null)throw new Exception("duplicate attribute");}
    NodeList cond=p.getElementsByTagNameNS(S,"Conditions"); if(cond.getLength()!=1)throw new Exception("ambiguous conditions"); Element c=(Element)cond.item(0);
    System.out.println(ok+" "+wrongRejected+" "+tamperRejected+" "+wrongIdRejected+" "+wrappingRejected+" "+dtdRejected);
    for(String x: new String[]{issuer,audience,name,map.get("tenant"),map.get("application"),map.get("namespace"),Long.toString(java.time.Instant.parse(c.getAttribute("NotBefore")).getEpochSecond()),Long.toString(java.time.Instant.parse(c.getAttribute("NotOnOrAfter")).getEpochSecond())})System.out.println(b64(x));
  }
}
