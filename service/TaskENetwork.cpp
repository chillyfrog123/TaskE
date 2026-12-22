#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <iphlpapi.h>
#include <evntrace.h>
#include <evntcons.h>
#include <sddl.h>
#include <tlhelp32.h>
#include <array>
#include <map>
#include <string>
#include <mutex>
#include <thread>
#include <atomic>
#include <algorithm>
#pragma comment(lib,"advapi32.lib")
#pragma comment(lib,"iphlpapi.lib")

static wchar_t serviceName[]=L"TaskENetwork";
static wchar_t logger[]=L"TaskE.Network.1";
static const GUID provider={0x7dd42a49,0x5329,0x4832,{0x8d,0xfd,0x43,0xd9,0x79,0x15,0x3a,0x88}};
static const GUID sessionId={0x418eeea0,0x115e,0x448c,{0xbf,0x3b,0x4f,0x8d,0xe4,0x18,0x89,0xe1}};
static HANDLE stopEvent;
static SERVICE_STATUS_HANDLE statusHandle;
static std::wstring reader;
static std::atomic<bool> consumerFailed=false;
struct Row { GUID adapter; UINT64 down,up; wchar_t name[128]; };
struct Snapshot { LONG seq; DWORD count; UINT64 started,tick,lost; Row rows[16384]; };
static_assert(sizeof(Row)==288 && offsetof(Snapshot,rows)==32);
using Address=std::array<BYTE,16>;
using Key=std::pair<DWORD,Address>;
struct Counts { UINT64 down=0,up=0; };
static std::mutex guard;
static std::map<Key,Counts> pending;
static std::atomic<UINT64> dropped=0;
static Address address(const BYTE* raw,bool v6){
    Address a{};
    if(!v6) a[10]=a[11]=255;
    memcpy(a.data()+(v6?0:12),raw,v6?16:4);
    return a;
}
static bool loopback(const Address& a){
    static const Address lo={0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1};
    return a==lo || (std::all_of(a.begin(),a.begin()+10,[](BYTE b){return !b;}) && a[10]==255 && a[11]==255 && a[12]==127);
}
// Microsoft-Windows-Kernel-Network v0 has PID, size, destination, source.
// TCP receive can list the local endpoint second. Keep only a matched
// local address, never store the peer or payload.
static std::map<Address,GUID> localLinks;
static void WINAPI consume(PEVENT_RECORD ev){
    const auto& h=ev->EventHeader;
    if(h.ProviderId!=provider || h.EventDescriptor.Version!=0) return;
    unsigned id=h.EventDescriptor.Id;
    switch(id){case 10:case 11:case 26:case 27:case 42:case 43:case 58:case 59:break;default:return;}
    bool v6=(id&16)!=0, recv=(id&1)!=0;
    unsigned width=v6?16:4;
    if(!ev->UserData || ev->UserDataLength<8+2*width) return;
    auto b=static_cast<const BYTE*>(ev->UserData);
    DWORD pid,n;
    memcpy(&pid,b,4); memcpy(&n,b+4,4);
    Address local=address(b+8+(recv?0:width),v6);
    Address other=address(b+8+(recv?width:0),v6);
    if(!n || loopback(local) || loopback(other)) return;
    std::lock_guard lock(guard);
    if(!localLinks.count(local))local=localLinks.count(other)?other:Address{};
    else if(localLinks.count(other))return; // host-local traffic
    if(pending.size()>=8192){++dropped;return;}
    auto& c=pending[{pid,local}];
    (recv?c.down:c.up)+=n;
}
static std::map<Address,GUID> interfaces(){
    std::map<Address,GUID> result;
    MIB_UNICASTIPADDRESS_TABLE* table=nullptr;
    if(GetUnicastIpAddressTable(AF_UNSPEC,&table))return result;
    for(ULONG i=0;i<table->NumEntries;i++){
        auto& row=table->Table[i];
        auto& sa=row.Address;
        auto a=sa.si_family==AF_INET6?address(sa.Ipv6.sin6_addr.u.Byte,true):
            address(reinterpret_cast<const BYTE*>(&sa.Ipv4.sin_addr),false);
        GUID g{};
        if(ConvertInterfaceLuidToGuid(&row.InterfaceLuid,&g))continue;
        auto [it,added]=result.emplace(a,g);
        if(!added && it->second!=g)it->second=GUID{};
    }
    FreeMibTable(table);
    return result;
}
static std::map<DWORD,std::wstring> processNames(){
    std::map<DWORD,std::wstring> names;
    HANDLE h=CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS,0);
    if(h!=INVALID_HANDLE_VALUE){
        PROCESSENTRY32W p{}; p.dwSize=sizeof(p);
        if(Process32FirstW(h,&p))do{names[p.th32ProcessID]=p.szExeFile;}while(Process32NextW(h,&p));
        CloseHandle(h);
    }
    return names;
}
#include "History.h"
static void publish(Snapshot* s,UINT64 lost){
    std::map<Key,Counts> work;
    auto links=interfaces();
    {std::lock_guard lock(guard);work.swap(pending);localLinks.swap(links);}
    static std::map<DWORD,std::wstring> previous;
    auto names=work.empty()?std::map<DWORD,std::wstring>{}:processNames();

    InterlockedIncrement(&s->seq);
    for(auto& [key,c]:work){
        auto [pid,addr]=key;
        GUID g=links[addr];
        auto name=names.count(pid)?names[pid]:previous.count(pid)?previous[pid]:L"Unknown";
        name.resize(std::min<size_t>(127,name.size()));
        addRow(*s,g,name,c);
    }
    if(!work.empty())previous.swap(names);
    adapterTotals(*s);
    s->lost=priorLoss+lost+dropped.load();
    s->tick=GetTickCount64();
    InterlockedIncrement(&s->seq);
}
struct Properties {
    EVENT_TRACE_PROPERTIES p{};
    wchar_t space[256]{};
    Properties(){
        p.Wnode.BufferSize=sizeof(*this);p.Wnode.Flags=WNODE_FLAG_TRACED_GUID;
        p.Wnode.Guid=sessionId;p.Wnode.ClientContext=1;
        p.LogFileMode=EVENT_TRACE_REAL_TIME_MODE;p.FlushTimer=1;
        p.LoggerNameOffset=offsetof(Properties,space);
    }
};
static DWORD run(Snapshot* s){
    Properties config;
    TRACEHANDLE session=0;
    DWORD err=StartTraceW(&session,logger,&config.p);
    if(err==ERROR_ALREADY_EXISTS){
        Properties old;
        if(!ControlTraceW(0,logger,&old.p,EVENT_TRACE_CONTROL_QUERY) && old.p.Wnode.Guid==sessionId){
            ControlTraceW(0,logger,&old.p,EVENT_TRACE_CONTROL_STOP);
            err=StartTraceW(&session,logger,&config.p);
        }
    }
    if(err)return err;
    err=EnableTraceEx2(session,&provider,EVENT_CONTROL_CODE_ENABLE_PROVIDER,TRACE_LEVEL_VERBOSE,0,0,5000,nullptr);
    EVENT_TRACE_LOGFILEW log{};
    log.LoggerName=logger;log.ProcessTraceMode=PROCESS_TRACE_MODE_REAL_TIME|PROCESS_TRACE_MODE_EVENT_RECORD;
    log.EventRecordCallback=consume;
    TRACEHANDLE trace=INVALID_PROCESSTRACE_HANDLE;
    if(!err){
        trace=OpenTraceW(&log);
        if(trace==INVALID_PROCESSTRACE_HANDLE)err=GetLastError();
    }
    if(!err){
        localLinks=interfaces();
        std::thread consumer([&]{
            ProcessTrace(&trace,1,nullptr,nullptr);
            consumerFailed=true;SetEvent(stopEvent);
        });

        Properties stats;
        unsigned ticks=0;
        do{
            if(++ticks%10==0)ControlTraceW(session,nullptr,&stats.p,EVENT_TRACE_CONTROL_QUERY);
            publish(s,UINT64(stats.p.EventsLost)+stats.p.RealTimeBuffersLost);
            if(ticks%5==0 && !checkpoint(*s))++dropped;
        }while(WaitForSingleObject(stopEvent,1000)==WAIT_TIMEOUT);
        if(consumerFailed)err=ERROR_OPERATION_ABORTED;
        DWORD stopped=ControlTraceW(session,nullptr,&config.p,EVENT_TRACE_CONTROL_STOP);
        if(stopped)CloseTrace(trace);
        consumer.join();
        if(!stopped)CloseTrace(trace);
        publish(s,UINT64(config.p.EventsLost)+config.p.RealTimeBuffersLost);
        if(!checkpoint(*s))err=ERROR_WRITE_FAULT;
    }else ControlTraceW(session,nullptr,&config.p,EVENT_TRACE_CONTROL_STOP);
    return err;
}
static void report(DWORD state,DWORD err=0){
    SERVICE_STATUS st{};st.dwServiceType=SERVICE_WIN32_OWN_PROCESS;st.dwCurrentState=state;
    st.dwControlsAccepted=state==SERVICE_RUNNING?SERVICE_ACCEPT_STOP|SERVICE_ACCEPT_SHUTDOWN:0;
    st.dwWin32ExitCode=err;st.dwWaitHint=state==SERVICE_STOP_PENDING?10000:0;
    SetServiceStatus(statusHandle,&st);
}
static void WINAPI handler(DWORD action){
    if(action==SERVICE_CONTROL_STOP||action==SERVICE_CONTROL_SHUTDOWN){
        report(SERVICE_STOP_PENDING);SetEvent(stopEvent);
    }
}
static void WINAPI service(DWORD,LPWSTR*){
    stopEvent=CreateEventW(nullptr,TRUE,FALSE,nullptr);
    statusHandle=RegisterServiceCtrlHandlerW(serviceName,handler);
    if(!statusHandle)return;
    if(!stopEvent){report(SERVICE_STOPPED,ERROR_NOT_ENOUGH_MEMORY);return;}
    PSECURITY_DESCRIPTOR sd=nullptr;
    auto acl=L"D:P(A;;GA;;;SY)(A;;GR;;;"+reader+L")";
    if(!ConvertStringSecurityDescriptorToSecurityDescriptorW(acl.c_str(),SDDL_REVISION_1,&sd,nullptr)){
        report(SERVICE_STOPPED,GetLastError());return;
    }
    SECURITY_ATTRIBUTES sa{sizeof(sa),sd,FALSE};
    HANDLE file=CreateFileMappingW(INVALID_HANDLE_VALUE,&sa,PAGE_READWRITE,0,sizeof(Snapshot),L"Global\\TaskE.Network.v2");
    DWORD err=GetLastError();LocalFree(sd);
    if(!file || err==ERROR_ALREADY_EXISTS){report(SERVICE_STOPPED,err);return;}
    auto s=static_cast<Snapshot*>(MapViewOfFile(file,FILE_MAP_WRITE,0,0,sizeof(Snapshot)));
    if(s){
        wchar_t dir[MAX_PATH]{};
        err=ERROR_ACCESS_DENIED;
        if(SUCCEEDED(SHGetFolderPathW(nullptr,CSIDL_LOCAL_APPDATA|CSIDL_FLAG_CREATE,nullptr,SHGFP_TYPE_CURRENT,dir))){
            prefix=std::wstring(dir)+L"\\TaskENetwork-";
            if(restore(*s)){report(SERVICE_RUNNING);err=run(s);}
            else err=ERROR_INVALID_DATA;
        }
        UnmapViewOfFile(s);
    }
    else err=GetLastError();
    CloseHandle(file);CloseHandle(stopEvent);report(SERVICE_STOPPED,err);
}
#ifdef TASKE_TEST
#include <cassert>
int wmain(){
    prefix=L"target\\net-test-"+std::to_wstring(GetCurrentProcessId())+L"-";
    auto s=std::make_unique<Snapshot>();
    assert(restore(*s));
    auto epoch=s->started;
    addRow(*s,GUID{},L"Example.exe",{100,25});
    assert(checkpoint(*s));
    addRow(*s,GUID{},L"Example.exe",{10,5});
    assert(checkpoint(*s));
    s=std::make_unique<Snapshot>();
    assert(restore(*s)&&s->started==epoch&&s->count==1&&s->rows[0].down==110&&s->rows[0].up==30);
    auto bad=CreateFileW((prefix+L"1").c_str(),GENERIC_WRITE,0,nullptr,TRUNCATE_EXISTING,0,nullptr);
    assert(bad!=INVALID_HANDLE_VALUE);CloseHandle(bad);
    assert(restore(*s)&&s->rows[0].down==100);
    DeleteFileW((prefix+L"1").c_str());DeleteFileW((prefix+L"0").c_str());
    for(unsigned id:{10,11,26,27,42,43,58,59}){
        bool v6=(id&16)!=0;
        BYTE b[40]={1,0,0,0,123};
        unsigned width=v6?16:4;
        b[8]=42;b[8+width]=43;
        for(unsigned offset:{8u,8u+width}){
            pending.clear();localLinks.clear();
            auto local=address(b+offset,v6);
            localLinks[local]=GUID{};
            EVENT_RECORD ev{};
            ev.EventHeader.ProviderId=provider;
            ev.EventHeader.EventDescriptor.Id=static_cast<USHORT>(id);
            ev.UserData=b;ev.UserDataLength=sizeof(b);
            consume(&ev);
            assert(pending.size()==1 && pending.begin()->first.second==local);
            auto counts=pending.begin()->second;
            assert(counts.up==((id&1)?0:123) && counts.down==((id&1)?123:0));
        }
    }
    return 0;
}
#else
int wmain(int argc,wchar_t**argv){
    if(argc!=2)return ERROR_INVALID_PARAMETER;
    PSID sid=nullptr;
    if(!ConvertStringSidToSidW(argv[1],&sid))return ERROR_INVALID_SID;
    LPWSTR canonical=nullptr;
    if(!ConvertSidToStringSidW(sid,&canonical))return ERROR_INVALID_SID;
    reader=canonical;LocalFree(canonical);LocalFree(sid);
    SERVICE_TABLE_ENTRYW table[]={{serviceName,service},{nullptr,nullptr}};
    return StartServiceCtrlDispatcherW(table)?0:GetLastError();
}

#endif
