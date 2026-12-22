#pragma once
#include <shlobj.h>
#include <memory>
#include <cstring>
#pragma comment(lib,"shell32.lib")

// Two alternating, flushed checkpoints. The old file is never truncated
// until its successor has been fully written, flushed and renamed.
struct DiskHeader { UINT64 magic,generation,epoch,loss,rows,checksum; };
static constexpr UINT64 magic=0x324b524f574e4554ULL;
static UINT64 generation=0,priorLoss=0;
static std::wstring prefix;
static UINT64 checksum(const DiskHeader& h,const Snapshot& s){
    UINT64 v=14695981039346656037ULL;
    auto mix=[&](const void* data,size_t n){
        auto p=static_cast<const unsigned char*>(data);
        while(n--)v=(v^*p++)*1099511628211ULL;
    };
    mix(&h,offsetof(DiskHeader,checksum));
    mix(s.rows,s.count*sizeof(Row));
    return v;
}
static bool checkpoint(const Snapshot& s){
    DiskHeader h{magic,generation+1,s.started,s.lost,s.count,0};
    h.checksum=checksum(h,s);
    auto dest=prefix+std::to_wstring(h.generation%2);
    auto tmp=prefix+L"tmp";
    HANDLE f=CreateFileW(tmp.c_str(),GENERIC_WRITE,0,nullptr,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,nullptr);
    if(f==INVALID_HANDLE_VALUE)return false;
    DWORD done=0,bytes=DWORD(sizeof(Row)*s.count);
    bool ok=WriteFile(f,&h,sizeof(h),&done,nullptr)&&done==sizeof(h)
        &&WriteFile(f,s.rows,bytes,&done,nullptr)&&done==bytes&&FlushFileBuffers(f);
    CloseHandle(f);
    if(!ok||!MoveFileExW(tmp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH))return false;
    generation=h.generation;
    return true;
}
static bool restore(Snapshot& s){
    bool exists=false;
    generation=0;
    auto candidate=std::make_unique<Snapshot>();
    for(auto suffix:{L"0",L"1",L"tmp"}){
        auto path=prefix+suffix;
        HANDLE f=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,nullptr);
        if(f==INVALID_HANDLE_VALUE){if(GetLastError()!=ERROR_FILE_NOT_FOUND)return false;continue;}
        if(wcscmp(suffix,L"tmp"))exists=true;
        DiskHeader h{};
        DWORD done=0;
        bool ok=ReadFile(f,&h,sizeof(h),&done,nullptr)&&done==sizeof(h)&&h.magic==magic
            &&h.rows<=std::size(s.rows)&&h.epoch&&h.generation>generation;
        if(ok){
            candidate->count=DWORD(h.rows);
            DWORD bytes=DWORD(h.rows*sizeof(Row));
            ok=ReadFile(f,candidate->rows,bytes,&done,nullptr)&&done==bytes&&checksum(h,*candidate)==h.checksum;
        }
        CloseHandle(f);
        if(ok){
            generation=h.generation;
            s.started=h.epoch;s.count=DWORD(h.rows);
            memcpy(s.rows,candidate->rows,s.count*sizeof(Row));
            s.lost=priorLoss=h.loss;
        }
    }
    if(!generation){
        if(exists)return false;
        FILETIME ft;GetSystemTimeAsFileTime(&ft);memcpy(&s.started,&ft,8);
        return checkpoint(s);
    }
    return true;
}

// Interface totals match the resource monitor's physical-first aggregate.
// U+0001 cannot be part of a Windows executable name.
static void addRow(Snapshot& s,const GUID& g,const std::wstring& name,Counts c,bool adapter=false){
    DWORD i=0;
    for(;i<s.count;i++){
        auto& r=s.rows[i];
        if(r.adapter==g && (adapter?r.name[0]==1:name==r.name))break;
    }
    if(i==std::size(s.rows)){++dropped;return;}
    auto& r=s.rows[i];
    if(i==s.count){r.adapter=g;++s.count;}
    if(adapter||!r.name[0])wcscpy_s(r.name,name.substr(0,127).c_str());
    r.down+=c.down;r.up+=c.up;
}
static void adapterTotals(Snapshot& s){
    static std::map<UINT64,Counts> previous;
    std::map<UINT64,Counts> next;
    MIB_IF_TABLE2* table=nullptr;
    if(GetIfTable2(&table))return;
    Counts physical{},all{};
    bool hardware=false;
    for(ULONG i=0;i<table->NumEntries;i++){
        auto& r=table->Table[i];
        auto flags=r.InterfaceAndOperStatusFlags;
        if(r.OperStatus!=IfOperStatusUp||r.Type==IF_TYPE_SOFTWARE_LOOPBACK||flags.FilterInterface)continue;
        auto id=r.InterfaceLuid.Value;
        next[id]={r.InOctets,r.OutOctets};
        Counts c{};
        if(auto it=previous.find(id);it!=previous.end()){
            if(r.InOctets>=it->second.down)c.down=r.InOctets-it->second.down;
            if(r.OutOctets>=it->second.up)c.up=r.OutOctets-it->second.up;
        }
        addRow(s,r.InterfaceGuid,std::wstring(1,1)+r.Alias,c,true);
        all.down+=c.down;all.up+=c.up;
        if(flags.HardwareInterface){hardware=true;physical.down+=c.down;physical.up+=c.up;}
    }
    FreeMibTable(table);
    previous.swap(next);
    addRow(s,GUID{},std::wstring(1,1),hardware?physical:all,true);
}
