#![cfg(feature = "network")]
use rtsql::executor::Value;
use rtsql::network::pg_messages;

#[test]
fn test_authentication_ok_serialization() {
    let bytes = pg_messages::authentication_ok();

    // PostgreSQL AuthenticationOk format: 'R' + length(8) + code(0)
    assert_eq!(bytes.len(), 9);
    assert_eq!(bytes[0], b'R'); // Message type

    // Length (Int32 BE): 8
    assert_eq!(bytes[1..5], [0, 0, 0, 8]);

    // Auth code (Int32 BE): 0 (AuthenticationOk)
    assert_eq!(bytes[5..9], [0, 0, 0, 0]);
}

#[test]
fn test_parameter_status_serialization() {
    let bytes = pg_messages::parameter_status("server_version", "14.0");

    // Format: 'S' + length + name(NUL) + value(NUL)
    assert_eq!(bytes[0], b'S');

    // Length = 4 (length field) + 14 (name) + 1 (NUL) + 4 (value) + 1 (NUL) = 24
    let length = i32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    assert_eq!(length, 24);
}

#[test]
fn test_backend_key_data_serialization() {
    let bytes = pg_messages::backend_key_data(12345, 67890);

    // Format: 'K' + length(12) + process_id + secret_key
    assert_eq!(bytes[0], b'K');
    assert_eq!(bytes.len(), 13);

    let length = i32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    assert_eq!(length, 12);
}

#[test]
fn test_ready_for_query_serialization() {
    let bytes = pg_messages::ready_for_query('I');

    // Format: 'Z' + length(5) + status('I')
    // Total: 1 (type) + 4 (length) + 1 (status) = 6 bytes
    assert_eq!(bytes[0], b'Z');
    assert_eq!(bytes.len(), 6);
    assert_eq!(bytes[5], b'I');
}

#[test]
fn test_row_description_serialization() {
    let columns = vec![
        ("id", Value::Int(0)),                  // OID 23
        ("name", Value::String(String::new())), // OID 25
    ];

    let bytes = pg_messages::row_description(&columns);

    // Format: 'T' + length + field_count + fields...
    assert_eq!(bytes[0], b'T');

    // Field count (Int16 BE): 2
    let field_count = i16::from_be_bytes([bytes[5], bytes[6]]);
    assert_eq!(field_count, 2);
}

#[test]
fn test_data_row_serialization() {
    let row = vec![
        Value::Int(42),
        Value::String("hello".to_string()),
        Value::Null,
    ];

    let bytes = pg_messages::data_row(&row);

    // Format: 'D' + length + column_count + columns...
    assert_eq!(bytes[0], b'D');

    // Column count (Int16 BE): 3
    let column_count = i16::from_be_bytes([bytes[5], bytes[6]]);
    assert_eq!(column_count, 3);
}

#[test]
fn test_command_complete_serialization() {
    let bytes = pg_messages::command_complete("SELECT 5");

    // Format: 'C' + length + tag(NUL)
    assert_eq!(bytes[0], b'C');
    assert!(bytes.ends_with(&[0])); // NUL terminated
}

#[test]
fn test_error_response_serialization() {
    let bytes = pg_messages::error_response("ERROR", "42000", "syntax error");

    // Format: 'E' + length + fields + NUL terminator
    assert_eq!(bytes[0], b'E'); // Message type

    // Verify severity field ('S')
    let s_pos = bytes
        .iter()
        .position(|&b| b == b'S')
        .expect("Severity field 'S' not found");
    let severity: Vec<u8> = bytes[s_pos + 1..]
        .iter()
        .take_while(|&&b| b != 0)
        .cloned()
        .collect();
    assert_eq!(severity, b"ERROR".to_vec());

    // Verify code field ('C')
    let c_pos = bytes
        .iter()
        .position(|&b| b == b'C')
        .expect("Code field 'C' not found");
    let code: Vec<u8> = bytes[c_pos + 1..]
        .iter()
        .take_while(|&&b| b != 0)
        .cloned()
        .collect();
    assert_eq!(code, b"42000".to_vec());

    // Verify message field ('M')
    let m_pos = bytes
        .iter()
        .position(|&b| b == b'M')
        .expect("Message field 'M' not found");
    let message: Vec<u8> = bytes[m_pos + 1..]
        .iter()
        .take_while(|&&b| b != 0)
        .cloned()
        .collect();
    assert_eq!(message, b"syntax error".to_vec());

    // Should end with NUL terminator (after all fields)
    assert!(bytes.ends_with(&[0]));
}

#[test]
fn test_sqlstate_mapping() {
    use rtsql::network::NetworkError;

    // Test ProtocolParse error mapping
    let (severity, code) =
        pg_messages::map_error_to_sqlstate(&NetworkError::ProtocolParse("test".to_string()));
    assert_eq!(code, "42000");
    assert_eq!(severity, "ERROR");

    // Test Io error mapping
    let (severity, code) =
        pg_messages::map_error_to_sqlstate(&NetworkError::Io(std::io::Error::other("test")));
    assert_eq!(code, "58000");
    assert_eq!(severity, "ERROR");
}

// ---------------------------------------------------------------------------
// MS59 T2：Extended Query 消息 builder 字节断言（design D12）
// ---------------------------------------------------------------------------

#[test]
fn test_parse_complete_serialization() {
    // ParseComplete: '1' + length(4)
    let bytes = pg_messages::parse_complete();
    assert_eq!(bytes, vec![b'1', 0, 0, 0, 4]);
}

#[test]
fn test_bind_complete_serialization() {
    // BindComplete: '2' + length(4)
    let bytes = pg_messages::bind_complete();
    assert_eq!(bytes, vec![b'2', 0, 0, 0, 4]);
}

#[test]
fn test_parameter_description_serialization() {
    // ParameterDescription: 't' + length + param_count(i16) + OIDs(i32)*
    let bytes = pg_messages::parameter_description(&[23i32, 25i32]);
    assert_eq!(bytes[0], b't');
    let length = i32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    assert_eq!(length, 14); // 4 + 2 (count) + 4 + 4
    assert_eq!(bytes[5..7], [0, 2]); // param count = 2
    assert_eq!(&bytes[7..11], &23i32.to_be_bytes());
    assert_eq!(&bytes[11..15], &25i32.to_be_bytes());
    assert_eq!(bytes.len(), 15);
}

#[test]
fn test_no_data_portal_suspended_close_complete_serialization() {
    assert_eq!(pg_messages::no_data(), vec![b'n', 0, 0, 0, 4]);
    assert_eq!(pg_messages::portal_suspended(), vec![b's', 0, 0, 0, 4]);
    assert_eq!(pg_messages::close_complete(), vec![b'3', 0, 0, 0, 4]);
}

#[test]
fn test_row_description_from_meta_serialization() {
    // RowDescription from ColumnMeta: 声明类型 → OID 映射与 sample-value 版同表；
    // `column_type: None` → OID 0、type size 0。
    let columns = vec![
        rtsql::result::ColumnMeta {
            name: "id".to_string(),
            column_type: Some(rtsql::storage::ColumnType::Int),
        },
        rtsql::result::ColumnMeta {
            name: "note".to_string(),
            column_type: None,
        },
    ];
    let bytes = pg_messages::row_description_from_meta(&columns);
    assert_eq!(bytes[0], b'T');
    let length = i32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    // len = 4 + 2 (count) + field("id", Int) + field("note", None)
    assert_eq!(length, 50);

    let mut pos = 5;
    let count = i16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
    assert_eq!(count, 2);
    pos += 2;

    // Field 1: "id" Int → OID 23, size 4
    let mut end = pos;
    while bytes[end] != 0 {
        end += 1;
    }
    assert_eq!(&bytes[pos..end], b"id");
    pos = end + 1;
    assert_eq!(&bytes[pos..pos + 4], &0i32.to_be_bytes()); // table OID
    pos += 4;
    assert_eq!(&bytes[pos..pos + 2], &0i16.to_be_bytes()); // column attr
    pos += 2;
    assert_eq!(&bytes[pos..pos + 4], &23i32.to_be_bytes()); // type OID
    pos += 4;
    assert_eq!(&bytes[pos..pos + 2], &4i16.to_be_bytes()); // type size
    pos += 2;
    assert_eq!(&bytes[pos..pos + 4], &(-1i32).to_be_bytes()); // type modifier
    pos += 4;
    assert_eq!(&bytes[pos..pos + 2], &0i16.to_be_bytes()); // format code (text)
    pos += 2;

    // Field 2: "note" 未知类型 → OID 0, size 0
    let mut end = pos;
    while bytes[end] != 0 {
        end += 1;
    }
    assert_eq!(&bytes[pos..end], b"note");
    pos = end + 1;
    pos += 4; // table OID (0)
    pos += 2; // column attr (0)
    assert_eq!(&bytes[pos..pos + 4], &0i32.to_be_bytes()); // type OID
    pos += 4;
    assert_eq!(&bytes[pos..pos + 2], &0i16.to_be_bytes()); // type size
    pos += 2;
    assert_eq!(&bytes[pos..pos + 4], &(-1i32).to_be_bytes());
    pos += 4;
    assert_eq!(&bytes[pos..pos + 2], &0i16.to_be_bytes());
    pos += 2;
    assert_eq!(pos, bytes.len());
}
