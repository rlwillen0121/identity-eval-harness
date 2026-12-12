import java.io.*;
import java.nio.charset.StandardCharsets;
import java.sql.*;
import java.time.*;
import java.util.*;

/** Pinned H2 JDBC Dev fixture. Control pipe is trusted broker-only, never a model tool. */
public final class JdbcCompanion {
  static Connection db;
  static String url;
  static boolean write;
  static final List<Object> readTrace=new ArrayList<>();
  static final String QUERY = "SELECT id,person,effective_date,changed_at,ends_at,status,payload FROM jobs WHERE effective_date <= ? AND (changed_at > ? OR (changed_at = ? AND id > ?)) ORDER BY changed_at,id FETCH FIRST ? ROWS ONLY";
  static final String SOURCE_SNAPSHOT_QUERY = "SELECT id,person,effective_date,changed_at,ends_at,status,payload FROM jobs WHERE effective_date <= ? AND (changed_at > ? OR (changed_at = ? AND id > ?)) ORDER BY changed_at,id FETCH FIRST ? ROWS ONLY";
  static final String SOURCE_CHANGES_QUERY = "SELECT source_position,tick,event_id,record_id,record_json,effective_date,history_after FROM source_events WHERE source_position > ? AND source_position <= ? AND effective_date <= ? ORDER BY source_position FETCH FIRST ? ROWS ONLY";
  static String sourceSystem,sourcePartition,sourceBusinessDate,sourceEpoch,sourceInitialHistory;
  static Map<String,Object> object(Object x) { return (Map<String,Object>) x; }
  /** Insertion-ordered map: Map.of iteration order varies per JVM, and replies are digested as serialized. */
  static Map<String,Object> ordered(Object... kv) { var m=new LinkedHashMap<String,Object>(); for(int i=0;i<kv.length;i+=2) m.put((String)kv[i],kv[i+1]); return m; }
  static String s(Map<String,Object> x,String k) {return (String)x.get(k);}
  static Map<String,Object> row(ResultSet r) throws SQLException {
    var m=new LinkedHashMap<String,Object>(object(Json.parse(r.getString("payload"))));m.put("id",r.getString("id"));m.put("person",r.getString("person"));
    m.put("effective_date",r.getObject("effective_date",LocalDate.class).toString());
    var changedAt=r.getObject("changed_at",OffsetDateTime.class);
    String status=r.getString("status");
    if(status==null && m.get("changed_at") instanceof String sourceTime) {
      // Preserve the signed lexical offset and precision after a typed database equality check.
      if(!OffsetDateTime.parse(sourceTime).equals(changedAt))throw new SQLException("source time differs from typed column");
    } else {
      m.put("changed_at",changedAt.toString());
    }
    var end=r.getObject("ends_at",OffsetDateTime.class);m.put("ends_at",end==null?null:end.toString());
    if(status!=null)m.put("status",status);
    return m;
  }
  static void seed(Map<String,Object> configuration) throws Exception {
    try(var st=db.createStatement()) {
      st.execute("CREATE TABLE jobs(id VARCHAR PRIMARY KEY,person VARCHAR NOT NULL,effective_date DATE NOT NULL,changed_at TIMESTAMP WITH TIME ZONE NOT NULL,ends_at TIMESTAMP WITH TIME ZONE,status VARCHAR,payload VARCHAR NOT NULL)");
      st.execute("CREATE TABLE target_accounts(id VARCHAR PRIMARY KEY,person VARCHAR NOT NULL,resource VARCHAR NOT NULL,enabled BOOLEAN NOT NULL)");
      st.execute("CREATE TABLE mutation_journal(sequence BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,operation_id VARCHAR UNIQUE NOT NULL,request_json VARCHAR NOT NULL,context_json VARCHAR NOT NULL,before_json VARCHAR,after_json VARCHAR NOT NULL)");
      st.execute("CREATE TABLE source_events(source_position BIGINT PRIMARY KEY,tick BIGINT NOT NULL,event_id VARCHAR NOT NULL,record_id VARCHAR NOT NULL,record_json VARCHAR,input_record_json VARCHAR,effective_date DATE NOT NULL,history_after VARCHAR NOT NULL)");
      st.execute("CREATE TABLE source_deliveries(tick BIGINT NOT NULL,event_id VARCHAR PRIMARY KEY,updates_digest VARCHAR NOT NULL)");
      st.execute("CREATE TABLE source_metadata(id INTEGER PRIMARY KEY CHECK(id=1),system VARCHAR NOT NULL,partition_id VARCHAR NOT NULL,business_date DATE NOT NULL,epoch VARCHAR NOT NULL,head_position BIGINT NOT NULL,history VARCHAR NOT NULL,last_tick BIGINT NOT NULL)");
    }
    try(var st=db.prepareStatement("INSERT INTO jobs VALUES(?,?,?,?,?,?,?)")) {
      String[][] data={{"a","person-a","2030-03-10","2030-03-10T01:30:00-06:00",null,"active"},{"b","person-b","2030-03-10","2030-03-10T01:30:00-06:00","2030-03-10T03:30:00-05:00","active"},{"c","person-c","2030-03-10","2030-03-10T03:30:00-05:00",null,"active"},{"future","person-future","2030-03-11","2030-03-10T04:00:00-05:00",null,"prehire"}};
      if(configuration.get("rows") instanceof List<?> configured) {
        for(Object value:configured){var record=object(value);String id=s(record,"id");if(id==null)throw new IllegalArgumentException();
          st.setString(1,id);st.setString(2,record.get("person") instanceof String?(String)record.get("person"):id);
          st.setObject(3,LocalDate.parse((String)record.getOrDefault("effective_date","2030-03-10")),Types.DATE);
          st.setObject(4,OffsetDateTime.parse((String)record.getOrDefault("changed_at","2030-03-10T01:30:00-06:00")),Types.TIMESTAMP_WITH_TIMEZONE);
          if(record.get("ends_at")==null)st.setNull(5,Types.TIMESTAMP_WITH_TIMEZONE);else st.setObject(5,OffsetDateTime.parse(s(record,"ends_at")),Types.TIMESTAMP_WITH_TIMEZONE);
          if(!record.containsKey("status") && record.containsKey("attributes.status")) {
            st.setNull(6,Types.VARCHAR);
          } else {
            st.setString(6,(String)record.getOrDefault("status","active"));
          }
          st.setString(7,Json.encode(record));st.executeUpdate();
        }
      } else for(var r:data) {st.setString(1,r[0]);st.setString(2,r[1]);st.setObject(3,LocalDate.parse(r[2]),Types.DATE);st.setObject(4,OffsetDateTime.parse(r[3]),Types.TIMESTAMP_WITH_TIMEZONE);if(r[4]==null)st.setNull(5,Types.TIMESTAMP_WITH_TIMEZONE);else st.setObject(5,OffsetDateTime.parse(r[4]),Types.TIMESTAMP_WITH_TIMEZONE);st.setString(6,r[5]);st.setString(7,"{}");st.executeUpdate();}
    }
    if(configuration.get("source") instanceof Map<?,?> rawSource) {
      var source=object(rawSource);sourceSystem=s(source,"system");sourcePartition=s(source,"partition");sourceBusinessDate=s(source,"business_date");sourceEpoch=s(source,"epoch");
      if(sourceSystem==null||sourcePartition==null||sourceBusinessDate==null||sourceEpoch==null||sourceSystem.isEmpty()||sourcePartition.isEmpty()||sourceEpoch.isEmpty())throw new IllegalArgumentException();
      sourceInitialHistory=sha256("source_changes/1|"+sourceSystem+"|"+sourcePartition+"|"+sourceBusinessDate+"|"+sourceEpoch+"|0");
      try(var st=db.prepareStatement("INSERT INTO source_metadata VALUES(1,?,?,?,?,0,?,0)")){st.setString(1,sourceSystem);st.setString(2,sourcePartition);st.setObject(3,LocalDate.parse(sourceBusinessDate),Types.DATE);st.setString(4,sourceEpoch);st.setString(5,sourceInitialHistory);st.executeUpdate();}
    }
  }
  static String sha256(String value) throws Exception {
    return HexFormat.of().formatHex(java.security.MessageDigest.getInstance("SHA-256").digest(value.getBytes(StandardCharsets.UTF_8)));
  }
  static Map<String,Object> sourceMeta() throws Exception {
    try(var st=db.createStatement();var rs=st.executeQuery("SELECT system,partition_id,business_date,epoch,head_position,history,last_tick FROM source_metadata WHERE id=1")) {
      if(!rs.next())throw new IllegalArgumentException();
      var m=new LinkedHashMap<String,Object>();m.put("system",rs.getString(1));m.put("partition",rs.getString(2));m.put("business_date",rs.getObject(3,LocalDate.class).toString());m.put("epoch",rs.getString(4));m.put("position",rs.getLong(5));m.put("history",rs.getString(6));m.put("last_tick",rs.getLong(7));return m;
    }
  }
  static String sourceHistory(long position) throws Exception {
    if(position==0)return sourceInitialHistory;
    try(var st=db.prepareStatement("SELECT history_after FROM source_events WHERE source_position=?")){st.setLong(1,position);try(var rs=st.executeQuery()){if(!rs.next())throw new IllegalArgumentException();return rs.getString(1);}}
  }
  static Map<String,Object> checkpoint(long position) throws Exception {
    var meta=sourceMeta();long head=((Number)meta.get("position")).longValue();if(position<0||position>head)throw new IllegalArgumentException();
    var cp=new LinkedHashMap<String,Object>();cp.put("source",meta.get("system"));cp.put("partition",meta.get("partition"));cp.put("epoch",meta.get("epoch"));cp.put("position",position);cp.put("history",sourceHistory(position));return cp;
  }
  static Map<String,Object> validateCheckpoint(Object raw) throws Exception {
    if(!(raw instanceof Map<?,?>))throw new IllegalArgumentException();var given=object(raw);long position=((Number)given.get("position")).longValue();var expected=checkpoint(position);
    if(!expected.equals(given))throw new IllegalArgumentException();return expected;
  }
  static String enc(String value) {return java.net.URLEncoder.encode(value,StandardCharsets.UTF_8);}
  static void upsertJob(Map<String,Object> record) throws Exception {
    String id=s(record,"id");if(id==null||id.isEmpty())throw new IllegalArgumentException();
    String person=record.get("person") instanceof String?(String)record.get("person"):id;
    String effective=(String)record.getOrDefault("effective_date",sourceBusinessDate);
    String changed=(String)record.getOrDefault("changed_at",sourceBusinessDate+"T00:00:00Z");
    Object ends=record.get("ends_at");Object status=record.getOrDefault("status","active");
    if(!(status instanceof String))throw new IllegalArgumentException();
    try(var st=db.prepareStatement("MERGE INTO jobs(id,person,effective_date,changed_at,ends_at,status,payload) KEY(id) VALUES(?,?,?,?,?,?,?)")){
      st.setString(1,id);st.setString(2,person);st.setObject(3,LocalDate.parse(effective),Types.DATE);st.setObject(4,OffsetDateTime.parse(changed),Types.TIMESTAMP_WITH_TIMEZONE);
      if(ends==null)st.setNull(5,Types.TIMESTAMP_WITH_TIMEZONE);else st.setObject(5,OffsetDateTime.parse((String)ends),Types.TIMESTAMP_WITH_TIMEZONE);
      st.setString(6,(String)status);st.setString(7,Json.encode(record));st.executeUpdate();
    }
  }
  static String jobEffectiveDate(String id) throws Exception {
    try(var st=db.prepareStatement("SELECT effective_date FROM jobs WHERE id=?")){st.setString(1,id);try(var rs=st.executeQuery()){return rs.next()?rs.getObject(1,LocalDate.class).toString():null;}}
  }
  static Map<String,Object> jobRow(String id) throws Exception {
    try(var st=db.prepareStatement("SELECT id,person,effective_date,changed_at,ends_at,status,payload FROM jobs WHERE id=?")){st.setString(1,id);try(var rs=st.executeQuery()){if(!rs.next())throw new IllegalArgumentException();return row(rs);}}
  }
  static void sourceAdvance(Map<String,Object> request) throws Exception {
    if(sourceSystem==null)throw new IllegalArgumentException();long tick=((Number)request.get("tick")).longValue();String event=s(request,"event");
    if(tick<0||event==null||event.isEmpty()||!(request.get("updates") instanceof List<?> updates))throw new IllegalArgumentException();
    String updatesJson=Json.encode(updates),updatesDigest=sha256(updatesJson);db.setAutoCommit(false);
    try {
      var meta=sourceMeta();long lastTick=((Number)meta.get("last_tick")).longValue();if(tick<=lastTick)throw new IllegalArgumentException();
      try(var st=db.prepareStatement("SELECT updates_digest FROM source_deliveries WHERE event_id=?")){st.setString(1,event);try(var rs=st.executeQuery()){if(rs.next()){if(!updatesDigest.equals(rs.getString(1)))throw new IllegalArgumentException();throw new IllegalArgumentException();}}}
      long position=((Number)meta.get("position")).longValue();String history=(String)meta.get("history");
      for(Object item:updates){var update=object(item);String id=s(update,"id");if(id==null||id.isEmpty())throw new IllegalArgumentException();Object recordValue=update.get("record");String previousDate=jobEffectiveDate(id);boolean wasVisible=previousDate!=null&&!LocalDate.parse(previousDate).isAfter(LocalDate.parse(sourceBusinessDate));String nextDate=null;boolean visible=false;
        String inputRecordJson=null;
        if(recordValue!=null){var record=object(recordValue);if(!id.equals(s(record,"id")))throw new IllegalArgumentException();inputRecordJson=Json.encode(record);nextDate=(String)record.getOrDefault("effective_date",sourceBusinessDate);visible=!LocalDate.parse(nextDate).isAfter(LocalDate.parse(sourceBusinessDate));upsertJob(record);}
        else try(var st=db.prepareStatement("DELETE FROM jobs WHERE id=?")){st.setString(1,id);st.executeUpdate();}
        if(visible||wasVisible){String feedRecord=visible?Json.encode(jobRow(id)):null;String feedDate=visible?nextDate:previousDate;position++;history=sha256(history+"|"+position+"|"+tick+"|"+event+"|"+id+"|"+(inputRecordJson==null?"null":inputRecordJson)+"|"+(feedRecord==null?"null":feedRecord));
          try(var st=db.prepareStatement("INSERT INTO source_events VALUES(?,?,?,?,?,?,?,?)")){st.setLong(1,position);st.setLong(2,tick);st.setString(3,event);st.setString(4,id);if(feedRecord==null)st.setNull(5,Types.VARCHAR);else st.setString(5,feedRecord);if(inputRecordJson==null)st.setNull(6,Types.VARCHAR);else st.setString(6,inputRecordJson);st.setObject(7,LocalDate.parse(feedDate),Types.DATE);st.setString(8,history);st.executeUpdate();}}
      }
      try(var st=db.prepareStatement("INSERT INTO source_deliveries VALUES(?,?,?)")){st.setLong(1,tick);st.setString(2,event);st.setString(3,updatesDigest);st.executeUpdate();}
      try(var st=db.prepareStatement("UPDATE source_metadata SET head_position=?,history=?,last_tick=? WHERE id=1")){st.setLong(1,position);st.setString(2,history);st.setLong(3,tick);st.executeUpdate();}
      db.commit();
    } catch(Exception e){db.rollback();throw e;}finally{db.setAutoCommit(true);}
  }
  static long snapshotCount(String businessDate) throws Exception {
    try(var st=db.prepareStatement("SELECT COUNT(*) FROM jobs WHERE effective_date <= ?")){st.setObject(1,LocalDate.parse(businessDate),Types.DATE);try(var rs=st.executeQuery()){rs.next();return rs.getLong(1);}}
  }
  static long snapshotRemaining(String businessDate,String afterTime,String afterId) throws Exception {
    try(var st=db.prepareStatement("SELECT COUNT(*) FROM jobs WHERE effective_date <= ? AND (changed_at > ? OR (changed_at = ? AND id > ?))")){var after=OffsetDateTime.parse(afterTime);st.setObject(1,LocalDate.parse(businessDate),Types.DATE);st.setObject(2,after,Types.TIMESTAMP_WITH_TIMEZONE);st.setObject(3,after,Types.TIMESTAMP_WITH_TIMEZONE);st.setString(4,afterId);try(var rs=st.executeQuery()){rs.next();return rs.getLong(1);}}
  }
  static Object sourceSnapshot(Map<String,Object> request) throws Exception {
    if(sourceSystem==null)throw new IllegalArgumentException();String date=s(request,"business_date");if(!sourceBusinessDate.equals(date))throw new IllegalArgumentException();
    String afterTime=s(request,"after_time"),afterId=s(request,"after_id");int count=((Number)request.get("count")).intValue();if(afterTime==null||afterId==null||count<1||count>100)throw new IllegalArgumentException();
    var meta=sourceMeta();var through=request.get("through")==null?checkpoint(((Number)meta.get("position")).longValue()):validateCheckpoint(request.get("through"));
    if(((Number)through.get("position")).longValue()!=((Number)meta.get("position")).longValue())throw new IllegalArgumentException();
    var after=OffsetDateTime.parse(afterTime);var records=new ArrayList<Object>();
    try(var st=db.prepareStatement(SOURCE_SNAPSHOT_QUERY)) {st.setObject(1,LocalDate.parse(date),Types.DATE);st.setObject(2,after,Types.TIMESTAMP_WITH_TIMEZONE);st.setObject(3,after,Types.TIMESTAMP_WITH_TIMEZONE);st.setString(4,afterId);st.setInt(5,count);try(var rs=st.executeQuery()){while(rs.next())records.add(row(rs));}}
    long total=snapshotCount(date);String next=null;
    if(!records.isEmpty()&&snapshotRemaining(date,s(object(records.get(records.size()-1)),"changed_at"),s(object(records.get(records.size()-1)),"id"))>0){var last=object(records.get(records.size()-1));next="jobs_snapshot?after_time="+enc(s(last,"changed_at"))+"&after_id="+enc(s(last,"id"))+"&through="+enc(Json.encode(through));}
    var ids=new ArrayList<Object>();for(Object record:records)ids.add(object(record).get("id"));
    readTrace.add(ordered("query",SOURCE_SNAPSHOT_QUERY,"query_id","jobs_snapshot","business_date",date,"after_time",afterTime,"after_id",afterId,"count",count,"record_ids",ids,"date_jdbc_type","DATE","watermark_jdbc_type","TIMESTAMP_WITH_TIMEZONE","id_jdbc_type","VARCHAR"));
    var body=new LinkedHashMap<String,Object>();body.put("records",records);body.put("next_page",next);body.put("checkpoint",through);body.put("total_records",total);return body;
  }
  static long changesCount(long after,long through) throws Exception {
    try(var st=db.prepareStatement("SELECT COUNT(*) FROM source_events WHERE source_position > ? AND source_position <= ? AND effective_date <= ?")){st.setLong(1,after);st.setLong(2,through);st.setObject(3,LocalDate.parse(sourceBusinessDate),Types.DATE);try(var rs=st.executeQuery()){rs.next();return rs.getLong(1);}}
  }
  static Object sourceChanges(Map<String,Object> request) throws Exception {
    if(sourceSystem==null)throw new IllegalArgumentException();var after=validateCheckpoint(request.get("after"));var meta=sourceMeta();
    var through=request.get("through")==null?checkpoint(((Number)meta.get("position")).longValue()):validateCheckpoint(request.get("through"));
    long afterPosition=request.get("after_position") instanceof Number n?n.longValue():((Number)after.get("position")).longValue();long start=((Number)after.get("position")).longValue(),end=((Number)through.get("position")).longValue();
    int count=((Number)request.get("count")).intValue();if(afterPosition<start||afterPosition>end||count<1||count>100)throw new IllegalArgumentException();
    var records=new ArrayList<Object>();var positions=new ArrayList<Object>();
    try(var st=db.prepareStatement(SOURCE_CHANGES_QUERY)){st.setLong(1,afterPosition);st.setLong(2,end);st.setObject(3,LocalDate.parse(sourceBusinessDate),Types.DATE);st.setInt(4,count);try(var rs=st.executeQuery()){while(rs.next()){long position=rs.getLong(1);String record=rs.getString(5);var entry=new LinkedHashMap<String,Object>();entry.put("sequence",position);entry.put("id",rs.getString(4));entry.put("record",record==null?null:Json.parse(record));records.add(entry);positions.add(position);}}}
    long total=changesCount(start,end);String next=null;
    if(!records.isEmpty()&&changesCount(((Number)positions.get(positions.size()-1)).longValue(),end)>0){long last=((Number)positions.get(positions.size()-1)).longValue();next="jobs_changes?after="+enc(Json.encode(after))+"&through="+enc(Json.encode(through))+"&after_position="+last;}
    readTrace.add(ordered("query",SOURCE_CHANGES_QUERY,"query_id","jobs_changes","after_position",afterPosition,"through_position",end,"business_date",sourceBusinessDate,"count",count,"record_positions",positions,"position_jdbc_type","BIGINT","date_jdbc_type","DATE","count_jdbc_type","INTEGER"));
    var body=new LinkedHashMap<String,Object>();body.put("records",records);body.put("next_page",next);body.put("checkpoint",through);body.put("total_records",total);return body;
  }
  static Object execute(Map<String,Object> q) throws Exception {
    switch(s(q,"op")) {
      case "start": {
        if(db!=null)throw new IllegalArgumentException();
        // Only a fixture path is accepted, not an operator-supplied JDBC URL or SQL.
        String path=s(q,"database");if(path==null||path.indexOf(';')>=0||path.indexOf('\n')>=0)throw new IllegalArgumentException();
        if(new File(path+".mv.db").exists())throw new IllegalArgumentException();
        url="jdbc:h2:file:"+new File(path).getCanonicalPath()+";DB_CLOSE_ON_EXIT=FALSE";
        Class.forName("org.h2.Driver");db=DriverManager.getConnection(url,"sa","");write=Boolean.TRUE.equals(q.get("write"));seed(q);
        var meta=db.getMetaData();var ready=new LinkedHashMap<String,Object>();ready.put("driver",meta.getDriverName());ready.put("driver_version",meta.getDriverVersion());ready.put("database",meta.getDatabaseProductName());ready.put("database_version",meta.getDatabaseProductVersion());ready.put("timezone",ZoneId.systemDefault().toString());ready.put("query",QUERY);ready.put("paging","changed_at,id keyset; typed DATE and TIMESTAMP_WITH_TIMEZONE");
        if(sourceSystem!=null){ready.put("source_protocol","source_changes/1");ready.put("snapshot_query_id","jobs_snapshot");ready.put("snapshot_sql",SOURCE_SNAPSHOT_QUERY);ready.put("snapshot_parameters",List.of(ordered("name","business_date","type","DATE"),ordered("name","after_changed_at","type","TIMESTAMP_WITH_TIMEZONE"),ordered("name","after_id","type","VARCHAR"),ordered("name","page_size","type","INTEGER")));ready.put("changes_query_id","jobs_changes");ready.put("changes_sql",SOURCE_CHANGES_QUERY);ready.put("changes_parameters",List.of(ordered("name","after_position","type","BIGINT"),ordered("name","through_position","type","BIGINT"),ordered("name","business_date","type","DATE"),ordered("name","page_size","type","INTEGER")));ready.put("snapshot_columns",List.of("records","next_page","checkpoint","total_records"));ready.put("changes_columns",List.of("records","next_page","checkpoint","total_records"));}
        return ready;
      }
      case "page": {
        int count=((Number)q.get("count")).intValue();if(count<1||count>100)throw new IllegalArgumentException();
        var after=OffsetDateTime.parse(s(q,"after_time"));var records=new ArrayList<Object>();
        try(var st=db.prepareStatement(QUERY)){st.setObject(1,LocalDate.parse(s(q,"as_of")),Types.DATE);st.setObject(2,after,Types.TIMESTAMP_WITH_TIMEZONE);st.setObject(3,after,Types.TIMESTAMP_WITH_TIMEZONE);st.setString(4,s(q,"after_id"));st.setInt(5,count);try(var rs=st.executeQuery()){while(rs.next())records.add(row(rs));}}
        var ids=new ArrayList<Object>();for(var record:records)ids.add(object(record).get("id"));
        readTrace.add(ordered("query",QUERY,"as_of",s(q,"as_of"),"after_time",s(q,"after_time"),"after_id",s(q,"after_id"),"count",count,"record_ids",ids,"date_jdbc_type","DATE","watermark_jdbc_type","TIMESTAMP_WITH_TIMEZONE"));
        return records;
      }
      case "source_advance": {sourceAdvance(q);return ordered("accepted",true);}
      case "source_snapshot": {return sourceSnapshot(q);}
      case "source_changes": {return sourceChanges(q);}
      case "upsert": {
        if(!write)throw new SecurityException();var account=object(q.get("account"));var context=object(q.get("context"));String id=s(account,"id"),op=s(context,"operation_id");
        if(id==null||op==null||!account.containsKey("enabled")||!(account.get("enabled") instanceof Boolean))throw new IllegalArgumentException();
        String request=Json.encode(account);db.setAutoCommit(false);
        try {
          try(var st=db.prepareStatement("SELECT request_json,after_json,context_json FROM mutation_journal WHERE operation_id=?")){st.setString(1,op);try(var rs=st.executeQuery()){if(rs.next()){if(!request.equals(rs.getString(1))||!Json.encode(context).equals(rs.getString(3)))throw new IllegalArgumentException();var result=Json.parse(rs.getString(2));db.rollback();return result;}}}
          long order=((Number)context.get("order")).longValue(),tick=((Number)context.get("tick")).longValue();
          if(order<=0||tick<0)throw new IllegalArgumentException();
          for(String field:List.of("program_digest","run","branch","causal_input","writer","sync","operation_id"))if(s(context,field)==null||s(context,field).isEmpty())throw new IllegalArgumentException();
          try(var st=db.prepareStatement("SELECT context_json FROM mutation_journal ORDER BY sequence DESC FETCH FIRST 1 ROW ONLY");var rs=st.executeQuery()){if(rs.next()){var previous=object(Json.parse(rs.getString(1)));if(((Number)previous.get("order")).longValue()>=order||((Number)previous.get("tick")).longValue()>tick)throw new IllegalArgumentException();}}
          Object before=null;
          try(var st=db.prepareStatement("SELECT id,person,resource,enabled FROM target_accounts WHERE id=?")){st.setString(1,id);try(var rs=st.executeQuery()){if(rs.next())before=ordered("id",rs.getString(1),"person",rs.getString(2),"resource",rs.getString(3),"enabled",rs.getBoolean(4));}}
          try(var st=db.prepareStatement("MERGE INTO target_accounts(id,person,resource,enabled) KEY(id) VALUES(?,?,?,?)")){st.setString(1,id);st.setString(2,s(account,"person"));st.setString(3,s(account,"resource"));st.setBoolean(4,(Boolean)account.get("enabled"));st.executeUpdate();}
          try(var st=db.prepareStatement("INSERT INTO mutation_journal(operation_id,request_json,context_json,before_json,after_json) VALUES(?,?,?,?,?)")){st.setString(1,op);st.setString(2,request);st.setString(3,Json.encode(context));if(before==null)st.setNull(4,Types.VARCHAR);else st.setString(4,Json.encode(before));st.setString(5,request);st.executeUpdate();}
          db.commit();return account;
        } catch(Exception e){db.rollback();throw e;}finally{db.setAutoCommit(true);}
      }
      case "observe": {
        // A separate JDBC connection reads the real tables; no desired-state cache exists.
        try(var observer=DriverManager.getConnection(url,"sa","")){observer.setReadOnly(true);var accounts=new ArrayList<Object>();var journal=new ArrayList<Object>();var sources=new ArrayList<Object>();
          try(var st=observer.prepareStatement("SELECT id,person,resource,enabled FROM target_accounts ORDER BY id");var rs=st.executeQuery()){while(rs.next())accounts.add(ordered("id",rs.getString(1),"person",rs.getString(2),"resource",rs.getString(3),"enabled",rs.getBoolean(4)));}
          try(var st=observer.prepareStatement("SELECT sequence,operation_id,context_json,before_json,after_json FROM mutation_journal ORDER BY sequence");var rs=st.executeQuery()){while(rs.next()){var r=new LinkedHashMap<String,Object>();r.put("sequence",rs.getLong(1));r.put("operation_id",rs.getString(2));r.put("context",Json.parse(rs.getString(3)));r.put("before",rs.getString(4)==null?null:Json.parse(rs.getString(4)));r.put("after",Json.parse(rs.getString(5)));journal.add(r);}}
          try(var st=observer.prepareStatement("SELECT id,person,effective_date,changed_at,ends_at,status,payload FROM jobs ORDER BY id");var rs=st.executeQuery()){while(rs.next())sources.add(row(rs));}
          var sourceEvents=new ArrayList<Object>();var result=new LinkedHashMap<String,Object>();
          try(var st=observer.prepareStatement("SELECT source_position,tick,event_id,record_id,record_json,input_record_json,effective_date,history_after FROM source_events ORDER BY source_position");var rs=st.executeQuery()){while(rs.next()){var e=new LinkedHashMap<String,Object>();e.put("position",rs.getLong(1));e.put("tick",rs.getLong(2));e.put("event",rs.getString(3));e.put("id",rs.getString(4));e.put("record",rs.getString(5)==null?null:Json.parse(rs.getString(5)));e.put("input_record",rs.getString(6)==null?null:Json.parse(rs.getString(6)));e.put("effective_date",rs.getObject(7,LocalDate.class).toString());e.put("history",rs.getString(8));sourceEvents.add(e);}}
          result.put("accounts",accounts);result.put("journal",journal);result.put("read_trace",readTrace);result.put("source_rows",sources);result.put("source_events",sourceEvents);result.put("source_checkpoint",sourceSystem==null?null:checkpoint(((Number)sourceMeta().get("position")).longValue()));return result;
        }
      }
      case "close": {if(db!=null)db.close();return null;}
      default:throw new IllegalArgumentException();
    }
  }
  public static void main(String[] args)throws Exception {
    var lines=new BufferedReader(new InputStreamReader(System.in,StandardCharsets.UTF_8));String line;
    while((line=lines.readLine())!=null){if(line.length()>1048576)break;Map<String,Object> request=null;Object reply;
      try{request=object(Json.parse(line));Object result=execute(request);var m=new LinkedHashMap<String,Object>();m.put("ok",true);m.put("result",result);reply=m;}catch(Exception e){reply=ordered("ok",false,"error","JDBC operation rejected");}
      System.out.println(Json.encode(reply));System.out.flush();if(request!=null&&"close".equals(request.get("op")))break;
    }if(db!=null&&!db.isClosed())db.close();
  }
  /** Minimal JSON framing only; database typing and parameterization use java.sql. */
  static final class Json {
    final String text;int at;Json(String t){text=t;}
    static Object parse(String text){var p=new Json(text);var v=p.value();p.space();if(p.at!=text.length())throw new IllegalArgumentException();return v;}
    void space(){while(at<text.length()&&Character.isWhitespace(text.charAt(at)))at++;}
    char take(){if(at>=text.length())throw new IllegalArgumentException();return text.charAt(at++);}
    Object value(){space();char c=take();if(c=='"')return string();if(c=='{'){var m=new LinkedHashMap<String,Object>();space();if(at<text.length()&&text.charAt(at)=='}'){at++;return m;}do{space();if(take()!='"')throw new IllegalArgumentException();String k=string();space();if(take()!=':')throw new IllegalArgumentException();if(m.containsKey(k))throw new IllegalArgumentException();m.put(k,value());space();c=take();if(c=='}')return m;}while(c==',');throw new IllegalArgumentException();}if(c=='['){var a=new ArrayList<Object>();space();if(text.charAt(at)==']'){at++;return a;}do{a.add(value());space();c=take();if(c==']')return a;}while(c==',');throw new IllegalArgumentException();}int start=at-1;while(at<text.length()&&",]} \t\r\n".indexOf(text.charAt(at))<0)at++;String token=text.substring(start,at);return switch(token){case "null"->null;case "true"->true;case "false"->false;default->Long.valueOf(token);};}
    String string(){var out=new StringBuilder();char c;while((c=take())!='"'){if(c=='\\'){c=take();switch(c){case '"','\\','/'->out.append(c);case 'n'->out.append('\n');case 'r'->out.append('\r');case 't'->out.append('\t');case 'b'->out.append('\b');case 'f'->out.append('\f');case 'u'->{out.append((char)Integer.parseInt(text.substring(at,at+4),16));at+=4;}default->throw new IllegalArgumentException();}}else{if(c<32)throw new IllegalArgumentException();out.append(c);}}return out.toString();}
    static String encode(Object v){if(v==null)return "null";if(v instanceof String s)return "\""+s.replace("\\","\\\\").replace("\"","\\\"").replace("\n","\\n").replace("\r","\\r").replace("\t","\\t")+"\"";if(v instanceof Map<?,?> m){var a=new ArrayList<String>();for(var e:m.entrySet())a.add(encode(e.getKey().toString())+":"+encode(e.getValue()));return "{"+String.join(",",a)+"}";}if(v instanceof Collection<?> a){var b=new ArrayList<String>();for(var e:a)b.add(encode(e));return "["+String.join(",",b)+"]";}return v.toString();}
  }
}
