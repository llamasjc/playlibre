#include <array>
#include <memory>
#include <string>
#include <vector>

#include <stdint.h>
#include <string.h>

struct lua_State;

namespace Luau
{
namespace CodeGen
{

enum class CodeGenCompilationResult
{
    Success = 0,
    NothingToCompile = 1,
    NotNativeModule = 2,
    CodeGenNotInitialized = 3,
    CodeGenOverflowInstructionLimit = 4,
    CodeGenOverflowBlockLimit = 5,
    CodeGenOverflowBlockInstructionLimit = 6,
    CodeGenAssemblerFinalizationFailure = 7,
    CodeGenLoweringFailure = 8,
    AllocationFailed = 9,
    Count = 10,
};

struct ProtoCompilationFailure
{
    CodeGenCompilationResult result = CodeGenCompilationResult::Success;
    std::string debugname;
    int line = -1;
};

struct CompilationResult
{
    CodeGenCompilationResult result = CodeGenCompilationResult::Success;
    std::vector<ProtoCompilationFailure> protoFailures;
};

struct CompilationStats;
class SharedCodeGenContext;

struct SharedCodeGenContextDeleter
{
    void operator()(const SharedCodeGenContext* context) const noexcept;
};

using UniqueSharedCodeGenContext = std::unique_ptr<SharedCodeGenContext, SharedCodeGenContextDeleter>;
using ModuleId = std::array<uint8_t, 16>;

UniqueSharedCodeGenContext createSharedCodeGenContext();
void create(lua_State* L, SharedCodeGenContext* codeGenContext);
CompilationResult compile(const ModuleId& moduleId, lua_State* L, int idx, unsigned int flags, CompilationStats* stats);

} // namespace CodeGen
} // namespace Luau

static Luau::CodeGen::SharedCodeGenContext* shared()
{
    static Luau::CodeGen::SharedCodeGenContext* context = Luau::CodeGen::createSharedCodeGenContext().release();
    return context;
}

extern "C" void mlua_codegen_create_shared(lua_State* L)
{
    Luau::CodeGen::create(L, shared());
}

extern "C" int mlua_codegen_compile_module(lua_State* L, int idx, const uint8_t* id)
{
    Luau::CodeGen::ModuleId moduleId;
    memcpy(moduleId.data(), id, moduleId.size());
    return int(Luau::CodeGen::compile(moduleId, L, idx, 0, nullptr).result);
}
